//! End-to-end tests: from `.zrk` source to a running process.
//!
//! This is the milestone of Phase 1. Everything else — lexer, parser, checker,
//! IR, backend — has its own tests; what is verified here is that the whole
//! spine works together, which is what `ZIRK_ROADMAP.md` states as the output
//! of the phase.
//!
//! The corpus lives in `tests/corpus/`. Each valid program has a `.out` file
//! with its expected output; the invalid ones have their diagnostics captured
//! as snapshots so a change in wording is visible in review.

#[path = "common/orphans.rs"]
mod orphans;
#[path = "../../zirk-runtime/src/private_storage.rs"]
mod private_storage;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use zirk_runtime_core::display::escape_display;

type TestCommand = Command;

// Native project startup can compile substantial standard-library code before
// binding the test server. Keep loopback clients alive for up to ten minutes.
const LOOPBACK_CONNECT_ATTEMPTS: usize = 12_000;

/// Path to the `zirk` executable produced by the workspace.
fn compiler() -> PathBuf {
    orphans::end_programs_if_interrupted();
    // The test binary lives in `<target>/<profile>/deps/`; the CLI is one level
    // up, next to the runtime static library it needs to link.
    let exe = std::env::current_exe().expect("the test executable");
    let profile = exe
        .parent()
        .and_then(|deps| deps.parent())
        .expect("unexpected Cargo layout");

    let candidate = profile.join(if cfg!(windows) { "zirk.exe" } else { "zirk" });
    assert!(
        candidate.is_file(),
        "the `zirk` executable was not found at {}; build the workspace first",
        candidate.display()
    );
    candidate
}

fn corpus(kind: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("corpus")
        .join(kind)
}

/// A private working directory per test, so parallel runs do not collide over
/// the `build/` directory.
fn workspace(name: &str) -> PathBuf {
    watch_current_test();
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("working directory");
    dir
}

/// Limit for a spawned `zirk run` to reach its first network or filesystem
/// step. It covers compiling and linking the fixture, which can take over three
/// minutes for a framework demo on a busy Intel runner; it does not bound the
/// behavior under test.
const STARTUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// Whether a failed connection only means that the fixture is still compiling.
/// Windows retries a refused loopback connection, so it reports a timeout.
fn listener_is_not_ready(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::TimedOut
    )
}

/// Longest time a single test may take. The slowest one, the valid corpus,
/// needs fifteen minutes on the Windows runner.
const TEST_LIMIT: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// Ends the test binary, naming the test, when one waits forever for a peer
/// that already gave up. Without it the whole CI job hangs with no evidence.
fn watch_current_test() {
    use std::collections::HashMap;
    use std::sync::{Mutex, Once};
    use std::thread::ThreadId;
    use std::time::Instant;

    static RUNNING: Mutex<Option<HashMap<ThreadId, (String, Instant)>>> = Mutex::new(None);
    static WATCHDOG: Once = Once::new();

    struct Finished(ThreadId);
    impl Drop for Finished {
        fn drop(&mut self) {
            if let Ok(mut running) = RUNNING.lock()
                && let Some(running) = running.as_mut()
            {
                running.remove(&self.0);
            }
        }
    }
    thread_local! {
        static GUARD: Finished = {
            let thread = std::thread::current();
            let name = thread.name().unwrap_or("unnamed").to_owned();
            RUNNING
                .lock()
                .unwrap()
                .get_or_insert_default()
                .insert(thread.id(), (name, Instant::now()));
            Finished(thread.id())
        };
    }

    GUARD.with(|_| {});
    WATCHDOG.call_once(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
                let running = RUNNING.lock().unwrap();
                let stuck = running.iter().flatten().find_map(|(_, (name, started))| {
                    (started.elapsed() > TEST_LIMIT).then(|| name.clone())
                });
                if let Some(name) = stuck {
                    eprintln!("test {name} did not finish within {TEST_LIMIT:?}; stopping");
                    std::process::exit(101);
                }
            }
        });
    });
}

/// Ends a `zirk` command that is still running, and what it runs. On Windows
/// the program outlives `zirk` and keeps its output open.
fn end_program(child: &mut std::process::Child) {
    #[cfg(windows)]
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .output();
    let _ = child.kill();
}

/// Waits for a spawned server fixture, failing instead of hanging when its peer
/// gave up first and the server keeps waiting for a connection.
fn wait_within_limit(mut child: std::process::Child) -> std::io::Result<std::process::Output> {
    use std::io::Read;

    fn drain(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    }

    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let limit = STARTUP_TIMEOUT * 2;
    let deadline = std::time::Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            end_program(&mut child);
            panic!("the Zirk fixture did not finish within {limit:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    Ok(std::process::Output {
        status,
        stdout: stdout.join().expect("read fixture stdout"),
        stderr: stderr.join().expect("read fixture stderr"),
    })
}

/// Makes the legacy test fixtures that use a function named `main` call it
/// explicitly. The language no longer gives that name entrypoint behavior;
/// the file entry executes only its top-level statements.
fn write_entry(path: impl AsRef<Path>, source: impl AsRef<str>) -> std::io::Result<()> {
    let source = source.as_ref();
    let has_main = source.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with("fn main(") || line.starts_with("pub fn main(")
    });
    let explicitly_calls_main = source.lines().any(|line| line.trim() == "main();");
    let contents = if has_main && !explicitly_calls_main {
        format!("{source}\nmain();\n")
    } else {
        source.to_owned()
    };
    std::fs::write(path, contents)
}

/// Seeds the same signed, exact-resource grant that a prior interactive
/// operation approval would leave behind. This keeps transport integration
/// tests focused on their host behavior without exercising an old blanket
/// approval command.
fn seed_exact_test_consent(project: &Path, home: &Path) {
    let manifest_path = project.join(".zkinit");
    let source = std::fs::read_to_string(&manifest_path).expect("permission fixture manifest");
    let manifest = match zirk_cli::project::parse_manifest(&source) {
        Ok(manifest) => manifest,
        Err(_) => {
            let legacy = zirk_cli::project::parse_legacy_manifest(&source)
                .expect("legacy permission fixture manifest");
            let canonical = zirk_cli::project::format_manifest(&legacy);
            std::fs::write(&manifest_path, canonical).expect("migrate permission fixture");
            legacy
        }
    };
    let scopes = test_permission_scopes(&manifest);
    seed_exact_test_consent_with_scopes(project, home, scopes);
}

fn test_permission_scopes(
    manifest: &zirk_cli::project::ProjectManifest,
) -> zirk_runtime_core::permission_grant::PermissionScopes {
    application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
        environment_read: manifest.environment_permissions.read_names.clone(),
        environment_secrets: manifest.environment_permissions.secret_names.clone(),
        environment_list_names: manifest.environment_permissions.list_names,
        network_connect: manifest.network_permissions.connect_origins.clone(),
        network_listen: manifest.network_permissions.listen_addresses.clone(),
        network_udp_destinations: manifest.network_permissions.udp_destinations.clone(),
        network_udp_listen: manifest.network_permissions.udp_listen_addresses.clone(),
        network_udp_broadcast_destinations: manifest
            .network_permissions
            .udp_broadcast_destinations
            .clone(),
        network_udp_multicast_groups: manifest.network_permissions.udp_multicast_groups.clone(),
        network_local_connect: manifest.network_permissions.local_connect_endpoints.clone(),
        network_local_listen: manifest.network_permissions.local_listen_endpoints.clone(),
        network_inspect_interfaces: manifest.network_permissions.inspect_interfaces,
        ..Default::default()
    })
}

fn seed_exact_test_consent_with_scopes(
    project: &Path,
    home: &Path,
    scopes: zirk_runtime_core::permission_grant::PermissionScopes,
) {
    use zirk_runtime_core::permission_grant::SignedPermissionGrant;

    let runtime = zirk_cli::approvals::runtime_environment_for_path(project)
        .expect("permission fixture runtime identity")
        .expect("manifest-backed project runtime identity");
    let security = approval_security_directory(home);
    let approvals = security.join("approvals");
    private_storage::create_dir_all(&approvals).expect("permission fixture approval directory");
    let key = [0x5a; 32];
    let key_path = security.join("permissions.key");
    std::fs::write(&key_path, key).expect("write fixture approval key");
    let mut scopes = scopes;
    let declarations = std::mem::take(&mut scopes.native_declarations);
    if !declarations.is_empty() {
        let record = SignedPermissionGrant::sign(
            runtime["ZIRK_RUNTIME_PROJECT_ID"].clone(),
            runtime["ZIRK_RUNTIME_MANIFEST_DIGEST"].clone(),
            zirk_runtime_core::permission_grant::PermissionScopes {
                native_declarations: declarations,
                ..Default::default()
            },
            &key,
        )
        .expect("sign fixture declarations");
        std::fs::write(
            approvals.join(format!(
                "{}.native.json",
                runtime["ZIRK_RUNTIME_PROJECT_ID"]
            )),
            record.encode_declarations().expect("encode declarations"),
        )
        .expect("write fixture declarations");
    }
    let signed = SignedPermissionGrant::sign(
        runtime["ZIRK_RUNTIME_PROJECT_ID"].clone(),
        runtime["ZIRK_RUNTIME_MANIFEST_DIGEST"].clone(),
        scopes,
        &key,
    )
    .expect("sign exact fixture consent");
    let project_id = &runtime["ZIRK_RUNTIME_PROJECT_ID"];
    std::fs::write(
        approvals.join(format!("{project_id}.json")),
        signed.encode().expect("encode exact fixture consent"),
    )
    .expect("write exact fixture consent");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600))
            .expect("protect fixture approval key");
        std::fs::set_permissions(
            approvals.join(format!("{project_id}.json")),
            std::fs::Permissions::from_mode(0o600),
        )
        .expect("protect fixture consent record");
    }
}

struct Output {
    status: i32,
    stdout: String,
    stderr: String,
}

/// Normalizes line breaks for comparison.
///
/// `println` emits the platform line break, as `ZIRK_STDLIB_SPEC.md` section 3
/// requires, so on Windows the output carries CRLF. A `.out` fixture cannot
/// encode both, and the interesting property is the content, not which byte
/// ends each line — that one is already pinned by the runtime tests.
fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
}

fn approval_security_directory(home: &Path) -> PathBuf {
    #[cfg(windows)]
    let root = home.join("AppData/Local/Zirk");
    #[cfg(not(windows))]
    let root = home.join(".local/share/zirk");
    root.join("security")
}

fn configure_test_home(command: &mut Command, home: &Path) {
    command.env("HOME", home);
    #[cfg(windows)]
    command.env("LOCALAPPDATA", home.join("AppData/Local"));
}

/// Runs the compiler over a source file, from its own working directory.
fn zirk(subcommand: &str, source: &Path, name: &str, extra: &[&str]) -> Output {
    let file_name = source.file_name().expect("file name").to_string_lossy();
    zirk_with_arg(subcommand, source, name, &file_name, extra)
}

/// Runs the compiler over a source file using an explicit command-line argument.
fn zirk_with_arg(subcommand: &str, source: &Path, name: &str, arg: &str, extra: &[&str]) -> Output {
    zirk_with_runtime_env(subcommand, source, name, arg, extra, &[])
}

fn zirk_with_runtime_env(
    subcommand: &str,
    source: &Path,
    name: &str,
    arg: &str,
    extra: &[&str],
    env: &[(&str, &str)],
) -> Output {
    let dir = workspace(name);
    let copied = dir.join(source.file_name().expect("file name"));
    if matches!(subcommand, "run" | "build") && !source.starts_with(corpus("invalid")) {
        let contents = std::fs::read_to_string(source).expect("read the source fixture");
        write_entry(&copied, contents).expect("write the source fixture");
    } else {
        std::fs::copy(source, &copied).expect("copy the source");
    }

    let output = TestCommand::new(compiler())
        .arg(subcommand)
        .arg(arg)
        .args(extra)
        .envs(env.iter().copied())
        .current_dir(&dir)
        .output()
        .expect("run the compiler");

    Output {
        status: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn run_stack_program(name: &str, program: &str) -> Output {
    let dir = workspace(name);
    let source = dir.join("stack.zrk");
    write_entry(&source, program).expect("write the program");
    let output = TestCommand::new(compiler())
        .args(["run", "stack.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run the compiler");
    Output {
        status: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[test]
fn unbounded_root_recursion_is_reported_as_stack_exhaustion() {
    let output = run_stack_program(
        "root_stack_exhaustion",
        "fn down(n: Int64): Int64 { return down(n + 1) + 1; }\ninmut depth = down(0);\n",
    );
    assert_eq!(output.status, 70, "stderr:\n{}", output.stderr);
    assert!(
        output.stderr.contains("stack overflow") && output.stderr.contains("StackOverflowError"),
        "stderr:\n{}",
        output.stderr
    );
}

#[test]
fn stack_exhaustion_is_catchable_on_every_stack_and_kind_of_call() {
    let output = run_stack_program(
        "catchable_stack_exhaustion",
        r#"import { stdout } from std.io;

fn down(n: Int64): Int64 { return down(n + 1) + 1; }
fn guarded(): String {
    try { return "{down(0)}"; } catch StackOverflowError(e) { return e.code(); }
}
class Node { construct() { mut next: Node = Node(); } }
class Base {
    construct() { }
    deep(): Int64 { return 1; }
}
class Child extends Base {
    construct() { super(); }
    #override
    deep(): Int64 { return super.deep() + this.deep(); }
}
class Text {
    #override
    to_string(): String { return "{this}x"; }
}
class Each { walk(): Void { this.walk(); } }

try { stdout.println("{down(0)}"); } catch StackOverflowError(e) { stdout.println("root {e.code()}"); }
try { mut node: Node = Node(); } catch StackOverflowError(e) { stdout.println("constructor {e.code()}"); }
try { stdout.println("{Child().deep()}"); } catch RuntimeError(e) { stdout.println("super {e.code()}"); }
try { stdout.println("{Text()}"); } catch StackOverflowError(e) { stdout.println("to_string {e.code()}"); }
try { mut each: Each? = Each(); each?.walk(); } catch StackOverflowError(e) { stdout.println("safe {e.code()}"); }

inmut::strict items: List<Int32> = [1, 2];
mut tasks = Concurrent.each(items, (item: Int32): String => guarded());
for code in tasks { stdout.println("task {code}"); }
mut workers = items.parallel.map((item: Int32): String => guarded()).collect();
for code in workers { stdout.println("worker {code}"); }
try { mut value = Thread.run((): Int64 => down(0)); } catch StackOverflowError(e) { stdout.println("thread {e.code()}"); }
"#,
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    let expected: String = [
        "root",
        "constructor",
        "super",
        "to_string",
        "safe",
        "task",
        "task",
        "worker",
        "worker",
        "thread",
    ]
    .iter()
    .map(|label| format!("{label} E_STACK_OVERFLOW\n"))
    .collect();
    assert_eq!(normalize(&output.stdout), expected);
}

#[test]
fn managed_background_error_handler_roots_throwable_and_captures_during_gc() {
    let source = corpus("valid").join("background_error_handler_receives_throwable.zrk");
    let output = zirk_with_runtime_env(
        "run",
        &source,
        "managed_background_error_roots",
        "background_error_handler_receives_throwable.zrk",
        &[],
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );
    assert_eq!(
        output.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(normalize(&output.stdout), "retained:detached failure\n");
}

#[test]
fn a_pointer_into_an_object_keeps_it_through_collections_in_a_release_build() {
    let name = "unsafe_field_pointer_keeps_its_object.zrk";
    let output = zirk_with_runtime_env(
        "run",
        &corpus("valid").join(name),
        "unsafe_field_pointer_collections",
        name,
        &["--release"],
        &[
            ("ZIRK_GC_THRESHOLD", "1"),
            ("ZIRK_GC_STRESS", "1"),
            ("ZIRK_GC_POISON", "1"),
        ],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "64000\n7\n64000\n8\n64000\n9\n");
}

#[test]
fn managed_background_error_handler_failure_is_reported_without_recursion() {
    let source = corpus("valid").join("background_error_handler_failure_contained.zrk");
    let output = zirk(
        "run",
        &source,
        "managed_background_error_handler_failure",
        &[],
    );
    assert_eq!(
        output.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(normalize(&output.stdout), "handler-called\n");
    assert!(
        output
            .stderr
            .contains("background error handler failed for job BackgroundJobId(1)"),
        "handler failure must be reported: {}",
        output.stderr
    );
}

#[test]
fn bundled_http_server_event_encoder_preserves_bounded_sse_framing() {
    let source = corpus("valid").join("http_server_event_encoding.zrk");
    let output = zirk("run", &source, "http_server_event_encoding", &[]);
    assert_eq!(
        output.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(
        normalize(&output.stdout),
        "encoded\nmessage reset\nline endings normalized\nevent injection rejected\nid injection rejected\n"
    );
}

// --- Valid programs ---------------------------------------------------------

#[test]
fn ordered_map_set_basics_match_the_native_runtime_contract() {
    let source = corpus("valid").join("ordered_map_set_basics.zrk");
    let expected = std::fs::read_to_string(source.with_extension("out"))
        .expect("ordered map and set fixture has expected output");
    let output = zirk("run", &source, "ordered_map_set_basics", &[]);
    assert_eq!(
        output.status, 0,
        "ordered_map_set_basics failed.\nstdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(normalize(&output.stdout), normalize(&expected));
}

#[test]
fn map_typed_values_round_trip_aggregate_layouts() {
    let source = corpus("valid").join("map_aggregate_values.zrk");
    let expected = std::fs::read_to_string(source.with_extension("out"))
        .expect("aggregate Map fixture has expected output");
    let output = zirk("run", &source, "map_aggregate_values", &[]);
    assert_eq!(
        output.status, 0,
        "map_aggregate_values failed.\nstdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(normalize(&output.stdout), normalize(&expected));
}

#[test]
fn float_collection_keys_canonicalize_signed_zero() {
    let source = corpus("valid").join("float_collection_keys.zrk");
    let expected = std::fs::read_to_string(source.with_extension("out"))
        .expect("floating collection key fixture has expected output");
    let output = zirk("run", &source, "float_collection_keys", &[]);
    assert_eq!(
        output.status, 0,
        "float_collection_keys failed.\nstdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(normalize(&output.stdout), normalize(&expected));
}

#[test]
fn unions_with_unlowered_payload_identities_fail_before_backend() {
    let source = corpus("invalid").join("union_unlowered_payloads.zrk");
    let output = zirk("check", &source, "union_unlowered_payloads", &[]);
    assert_ne!(output.status, 0);
    assert!(
        output.stderr.matches("error[E0423]").count() >= 2,
        "expected both unsupported union compositions to receive source diagnostics:\n{}",
        output.stderr
    );
    assert!(!output.stderr.contains("panicked at"), "{}", output.stderr);
}

#[test]
fn a_value_that_fits_two_union_members_is_reported() {
    let source = corpus("invalid").join("union_ambiguous_member.zrk");
    let output = zirk("check", &source, "union_ambiguous_member", &[]);
    assert_ne!(output.status, 0);
    assert!(
        output
            .stderr
            .contains("`Both` fits more than one member of `A | B`"),
        "{}",
        output.stderr
    );
}

#[test]
fn oversized_union_payload_fails_during_layout_validation() {
    let source = corpus("invalid").join("union_oversized_payload.zrk");
    let output = zirk("build", &source, "union_oversized_payload", &[]);
    assert_ne!(output.status, 0);
    assert!(
        output.stderr.contains("error[E0513]")
            && output
                .stderr
                .contains("exceeding the 4096-byte inline limit"),
        "expected the source diagnostic for oversized inline union payloads:\n{}",
        output.stderr
    );
    assert!(!output.stderr.contains("panicked at"), "{}", output.stderr);
    assert!(
        !PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("union_oversized_payload")
            .join("union_oversized_payload")
            .exists(),
        "layout validation must fail before a native executable is emitted"
    );
}

#[test]
fn std_collections_aliases_share_builtin_type_identities() {
    let source = corpus("valid").join("standard_collections_facade.zrk");
    let expected = std::fs::read_to_string(source.with_extension("out"))
        .expect("standard collection facade fixture has expected output");
    let output = zirk("run", &source, "standard_collections_facade", &[]);
    assert_eq!(
        output.status, 0,
        "standard_collections_facade failed.\nstdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(normalize(&output.stdout), normalize(&expected));
}

#[test]
fn float128_printing_keeps_precision_beyond_float64() {
    let source = corpus("valid").join("float128_prints.zrk");
    let expected = std::fs::read_to_string(source.with_extension("out"))
        .expect("Float128 fixture has expected output");
    let output = zirk("run", &source, "float128_prints", &[]);
    assert_eq!(
        output.status, 0,
        "float128_prints failed.\nstdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(normalize(&output.stdout), normalize(&expected));
}

#[test]
fn dynamic_object_properties_read_write_and_raise_catchable_missing_errors() {
    for name in [
        "dynamic_object_named_read",
        "class_dynamic_object_properties",
        "class_contract_seals_dynamic_keys",
        "dynamic_object_contract_conformance",
        "dynamic_object_missing_read_catch",
        "dynamic_cast_mismatch_catch",
        "json_generated_codec",
        "json_generated_codec_implicit_json",
        "json_generated_codec_collections",
        "json_generated_codec_field_defaults",
        "json_generated_codec_payload_enum",
        "json_contract_codec",
        "object_spread_shallow_copy",
    ] {
        let source = corpus("valid").join(format!("{name}.zrk"));
        let expected = std::fs::read_to_string(source.with_extension("out"))
            .expect("dynamic object fixture has expected output");
        let output = zirk("run", &source, name, &[]);
        assert_eq!(
            output.status, 0,
            "{name} failed.\nstdout:\n{}\nstderr:\n{}",
            output.stdout, output.stderr
        );
        assert_eq!(normalize(&output.stdout), normalize(&expected), "{name}");
    }
}

/// Every valid program compiles, runs with its declared status, and prints its `.out` file.
#[test]
fn the_valid_corpus_compiles_and_produces_the_expected_output() {
    check_valid_corpus(&[], "valid", 4);
}

/// The optimized build of every valid program must match the same status and
/// output as the default build above.
#[test]
fn the_valid_corpus_matches_in_release_builds() {
    check_valid_corpus(&["--release"], "release", 4);
}

fn check_valid_corpus(extra: &[&str], prefix: &str, workers: usize) {
    let programs = std::fs::read_dir(corpus("valid"))
        .expect("read the corpus")
        .map(|entry| entry.expect("corpus entry").path())
        .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("zrk"))
        .collect::<Vec<_>>();
    assert!(
        programs.len() >= 10,
        "the corpus shrank unexpectedly: {} programs",
        programs.len()
    );
    let programs = match std::env::var("ZIRK_CORPUS_SAMPLE") {
        Ok(always) => corpus_sample(programs, &always),
        Err(_) => programs,
    };

    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(path) =
                    programs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    check_valid_program(path, extra, prefix);
                }
            });
        }
    });
}

/// The programs `scripts/check-quick.py` runs: one of every six of each
/// feature, which is the first word of the name, and those named in `always`.
fn corpus_sample(mut programs: Vec<PathBuf>, always: &str) -> Vec<PathBuf> {
    programs.sort();
    let mut seen = std::collections::HashMap::new();
    programs.retain(|path| {
        let name = path.file_stem().expect("stem").to_string_lossy();
        let feature = name.split('_').next().unwrap_or(&name).to_owned();
        let position = seen.entry(feature).or_insert(0);
        *position += 1;
        (*position - 1) % 6 == 0 || always.split(',').any(|other| other == name)
    });
    programs
}

fn check_valid_program(path: &Path, extra: &[&str], prefix: &str) {
    let name = path
        .file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned();
    let expected = std::fs::read_to_string(path.with_extension("out")).unwrap_or_else(|_| {
        panic!("`{name}.out` is missing: every valid program declares its expected output")
    });
    let expected_status = std::fs::read_to_string(path.with_extension("exit"))
        .map(|value| value.trim().parse::<i32>().expect("valid exit status"))
        .unwrap_or(0);

    let output = zirk("run", path, &format!("{prefix}_{name}"), extra);

    assert_eq!(
        output.status, expected_status,
        "`{name}` {extra:?} exited with an unexpected status.\nstdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(
        normalize(&output.stdout),
        normalize(&expected),
        "`{name}` {extra:?} printed something different than expected"
    );
}

#[test]
fn concurrent_first_uses_completion_order_and_aggregates_failures() {
    for name in [
        "concurrent_first_completion_order",
        "concurrent_first_tie_input_order",
        "concurrent_first_failure_then_success",
        "concurrent_first_all_fail_suppressed",
        "concurrent_first_cleanup_failure",
    ] {
        let source = corpus("valid").join(format!("{name}.zrk"));
        let expected = std::fs::read_to_string(source.with_extension("out"))
            .expect("focused first fixture has expected output");
        let output = zirk("run", &source, &format!("focused_{name}"), &[]);
        assert_eq!(
            output.status, 0,
            "`{name}` failed.\nstdout:\n{}\nstderr:\n{}",
            output.stdout, output.stderr
        );
        assert_eq!(
            normalize(&output.stdout),
            normalize(&expected),
            "`{name}` output"
        );
    }
}

#[test]
fn concurrent_within_first_and_settled_enforce_deadlines() {
    for name in [
        "concurrent_within_first_winner",
        "concurrent_within_first_timeout",
        "concurrent_within_first_timeout_joins_cleanup",
        "concurrent_within_first_caller_cancellation",
        "concurrent_within_first_roots_managed_winner",
        "concurrent_within_settled_timeout",
        "concurrent_within_settled_timeout_joins_cleanup",
        "concurrent_within_settled_success",
        "concurrent_within_negative_duration",
    ] {
        let source = corpus("valid").join(format!("{name}.zrk"));
        let expected = std::fs::read_to_string(source.with_extension("out"))
            .expect("focused within fixture has expected output");
        let output = zirk("run", &source, &format!("focused_{name}"), &[]);
        assert_eq!(
            output.status, 0,
            "`{name}` failed.\nstdout:\n{}\nstderr:\n{}",
            output.stdout, output.stderr
        );
        assert_eq!(
            normalize(&output.stdout),
            normalize(&expected),
            "`{name}` output"
        );
    }
}

#[test]
fn concurrent_task_capacity_is_caught_and_reusable_from_zirk() {
    let name = "concurrent_task_capacity_ceiling";
    let source = corpus("valid").join(format!("{name}.zrk"));
    let expected = std::fs::read_to_string(source.with_extension("out"))
        .expect("task-capacity fixture has expected output");
    let output = zirk("run", &source, "concurrent_task_capacity_ceiling", &[]);

    assert_eq!(
        output.status, 0,
        "`{name}` did not run successfully.\nstdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(normalize(&output.stdout), normalize(&expected));
}

#[test]
fn background_capacity_error_is_constructible_and_catchable_from_zirk() {
    let name = "background_capacity_error_catch";
    let source = corpus("valid").join(format!("{name}.zrk"));
    let expected = std::fs::read_to_string(source.with_extension("out"))
        .expect("background-capacity fixture has expected output");
    let output = zirk("run", &source, name, &[]);

    assert_eq!(
        output.status, 0,
        "`{name}` did not run successfully.\nstdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(normalize(&output.stdout), normalize(&expected));
}

#[test]
fn app_shutdown_grace_is_configurable_from_native_zirk_and_negative_literals_are_rejected() {
    let name = "app_shutdown_grace_configured";
    let source = corpus("valid").join(format!("{name}.zrk"));
    let output = zirk("run", &source, name, &[]);
    assert_eq!(
        output.status, 124,
        "configured shutdown grace should use the approved expiry status.\nstdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(
        normalize(&output.stdout),
        "negative rejected\nroot completed\n"
    );
    assert!(output.stderr.contains("background shutdown grace expired"));
    assert!(output.stderr.contains("unfinished jobs: ["));

    let negative = corpus("invalid").join("app_shutdown_grace_negative.zrk");
    let output = zirk("check", &negative, "app_shutdown_grace_negative", &[]);
    assert_ne!(output.status, 0, "negative literal grace must fail in sema");
    assert!(output.stderr.contains("requires a non-negative Duration"));

    let wrong_type = corpus("invalid").join("app_shutdown_grace_wrong_type.zrk");
    let output = zirk("check", &wrong_type, "app_shutdown_grace_wrong_type", &[]);
    assert_ne!(output.status, 0, "non-Duration grace must fail in sema");
    assert!(
        output
            .stderr
            .contains("no implicit conversion from Int32 to Duration"),
        "{}",
        output.stderr
    );
}

#[test]
fn the_reference_program_of_the_roadmap_runs() {
    let source = corpus("valid").join("hello.zrk");
    let output = zirk("run", &source, "reference", &[]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "Hola desde Zirk\n");
}

#[test]
fn the_reference_program_runs_without_the_zrk_extension() {
    let source = corpus("valid").join("hello.zrk");
    let output = zirk_with_arg("run", &source, "reference_bare", "hello", &[]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "Hola desde Zirk\n");
}

#[test]
fn the_concurrent_examples_program_runs() {
    // `examples/concurrent_examples.zrk` — the normative showcase for
    // `concurrent-blocks-and-timers`.
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples")
        .join("concurrent_examples.zrk");
    let output = zirk("run", &source, "concurrent_examples", &[]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "10\n1\n2\n3\n42\ncaught: boom\n");
}

#[test]
fn concurrent_join_round_trips_nested_managed_record_results() {
    let source = std::env::temp_dir().join(format!(
        "zirk-managed-task-result-{}-{}.zrk",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    write_entry(
        &source,
        "import { stdout } from std.io;\n\
         class Inner { text: String; construct(text: String) { this.text = text; } }\n\
         class Outer { prefix: Int64; inner: Inner; construct(prefix: Int64, inner: Inner) { this.prefix = prefix; this.inner = inner; } }\n\
         enum MaybeText { Some(value: String), None }\n\
         fn make_outer(): Outer { return Outer(prefix: 5, inner: Inner(text: \"task result survived\")); }\n\
         fn make_enum(): MaybeText { return MaybeText.Some(value: \"enum result survived\"); }\n\
         fn make_wide(): Int128 { return 123456789123456789012345678901234567; }\n\
         fn churn(): Int32 { mut values: List<Int32> = [0 .. 4096]; return 7; }\n\
         fn main(): Void {\n\
           concurrent {\n\
             inmut value: Outer = make_outer();\n\
             inmut enum_value: MaybeText = make_enum();\n\
             inmut wide: Int128 = make_wide();\n\
             inmut churned: Int32 = churn();\n\
           }\n\
           stdout.println(value.inner.text);\n\
           match enum_value {\n\
             MaybeText.Some(text) => stdout.println(text);\n\
             MaybeText.None => stdout.println(\"empty\");\n\
           }\n\
           stdout.println(wide);\n\
         }\n",
    )
    .expect("write managed-result test source");
    let dir = workspace("concurrent_managed_result_gc");
    let input_name = "managed_result.zrk";
    std::fs::copy(&source, dir.join(input_name)).expect("copy managed-result source");
    let output = TestCommand::new(compiler())
        .arg("run")
        .arg(input_name)
        .env("ZIRK_GC_THRESHOLD", "8192")
        .env("ZIRK_GC_STRESS", "1")
        .env("ZIRK_GC_TRACE", "1")
        .current_dir(&dir)
        .output()
        .expect("run managed-result program under forced GC");
    let _ = std::fs::remove_file(source);

    assert_eq!(
        output.status.code().unwrap_or(-1),
        0,
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("[zirk-gc] collection"),
        "the managed-result regression must observe a real collection; stderr:\n{stderr}"
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "task result survived\nenum result survived\n123456789123456789012345678901234567\n"
    );
}

#[test]
fn the_channel_examples_program_runs() {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples")
        .join("channel_examples.zrk");
    let output = zirk("run", &source, "channel_examples", &[]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "6\n60\n4\n16\n");
}

#[test]
fn a_drained_channel_list_survives_collection() {
    let source =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/channel_examples.zrk");
    let output = zirk_with_runtime_env(
        "run",
        &source,
        "drained_channel_list_survives_collection",
        "channel_examples.zrk",
        &[],
        &COLLECT_ALWAYS,
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "6\n60\n4\n16\n");
}

#[test]
fn the_parallel_examples_program_runs() {
    // `examples/parallel_examples.zrk` — the normative showcase for
    // `parallel-cpu-regions`.
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples")
        .join("parallel_examples.zrk");
    let output = zirk("run", &source, "parallel_examples", &[]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "compressed\ncores option ok\n36\n40\n2\n9\n"
    );
}

#[test]
fn build_produces_an_executable_that_runs_on_its_own() {
    let source = corpus("valid").join("hello.zrk");
    let dir = workspace("build_only");
    let copied = dir.join("hello.zrk");
    write_entry(
        &copied,
        std::fs::read_to_string(&source).expect("read the source"),
    )
    .expect("write the source");

    let build = TestCommand::new(compiler())
        .arg("build")
        .arg("hello.zrk")
        .current_dir(&dir)
        .output()
        .expect("run the compiler");

    assert!(
        build.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );

    // `build` prints the path of what it produced, so it can be piped.
    let executable = String::from_utf8_lossy(&build.stdout).trim().to_string();
    let executable = dir.join(&executable);
    assert!(
        executable.is_file(),
        "the announced executable does not exist: {}",
        executable.display()
    );

    let run = Command::new(&executable).output().expect("run the binary");
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "Hola desde Zirk\n"
    );
}

#[test]
fn scalar_singleton_unions_match_and_execute_on_native_backend() {
    let root = workspace("scalar_singleton_union_native");
    let source = root.join("singletons.zrk");
    std::fs::write(
        &source,
        "import { stdout } from std.io;\n\
         type Day = Date(2026, 12, 25) | Date(2027, 1, 1);\n\
         type Wait = 250ms | 1s;\n\
         type ClockTime = Time(9, 30) | Time(17, 0);\n\
         type Moment = DateTime(Date(2026, 12, 25), Time(9, 30)) | DateTime(Date(2027, 1, 1), Time(0, 0));\n\
         type CivilOrClock = Date(2026, 12, 25) | Time(9, 30);\n\
         type Number = 1 | 2;\n\
         type Word = \"one\" | \"two\";\n\
         type Letter = 'a' | 'b';\n\
         type Ratio = 1.5f64 | 2.5f64;\n\
         type Money = 1.25 | 2.5;\n\
         type Flag = true | false;\n\
         fn day(value: Day): String { return match value { Date(2026, 12, 25) => \"holiday\"; Date(2027, 1, 1) => \"new year\"; }; }\n\
         fn wait(value: Wait): String { return match value { 250ms => \"short\"; 1s => \"long\"; }; }\n\
         fn clock_time(value: ClockTime): String { return match value { Time(9, 30) => \"morning\"; Time(17, 0) => \"evening\"; }; }\n\
         fn moment(value: Moment): String { return match value { DateTime(Date(2026, 12, 25), Time(9, 30)) => \"holiday\"; DateTime(Date(2027, 1, 1), Time(0, 0)) => \"new year\"; }; }\n\
         fn civil_or_clock(value: CivilOrClock): String { return match value { Date(2026, 12, 25) => \"date\"; Time(9, 30) => \"time\"; }; }\n\
         fn number(value: Number): String { return match value { 1 => \"one\"; 2 => \"two\"; }; }\n\
         fn word(value: Word): String { return match value { \"one\" => \"first\"; \"two\" => \"second\"; }; }\n\
         fn letter(value: Letter): String { return match value { 'a' => \"first\"; 'b' => \"second\"; }; }\n\
         fn ratio(value: Ratio): String { return match value { 1.5f64 => \"first\"; 2.5f64 => \"second\"; }; }\n\
         fn money(value: Money): String { return match value { 1.25 => \"first\"; 2.5 => \"second\"; }; }\n\
         fn flag(value: Flag): String { return match value { true => \"yes\"; false => \"no\"; }; }\n\
         fn main(): Void { stdout.println(day(Date(2026, 12, 25))); stdout.println(wait(1s)); stdout.println(clock_time(Time(17, 0))); stdout.println(moment(DateTime(Date(2027, 1, 1), Time(0, 0)))); stdout.println(civil_or_clock(Time(9, 30))); stdout.println(number(2)); stdout.println(word(\"two\")); stdout.println(letter('b')); stdout.println(ratio(2.5f64)); stdout.println(money(2.5)); stdout.println(flag(true)); }\n\
         main();\n",
    )
    .expect("write native singleton union source");
    let output = zirk("run", &source, "scalar_singleton_union_native_run", &[]);
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "holiday\nlong\nevening\nnew year\ntime\ntwo\nsecond\nsecond\nsecond\nsecond\nyes\n"
    );
}

#[test]
fn enum_constant_singleton_unions_execute_with_exact_variant_identity() {
    let root = workspace("enum_constant_union_native");
    let source = root.join("enum_union.zrk");
    std::fs::write(
        &source,
        "import { stdout } from std.io;\n\
         enum Shade { Red, Blue }\n\
         type Color = Shade.Red | Shade.Blue;\n\
         fn label(value: Color): String { return match value { Shade.Red => \"red\"; Shade.Blue => \"blue\"; }; }\n\
         fn main(): Void { stdout.println(label(Shade.Red)); stdout.println(label(Shade.Blue)); }\n\
         main();\n",
    )
    .expect("write enum singleton union source");
    let output = zirk("run", &source, "enum_constant_union_native_run", &[]);
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "red\nblue\n");
}

#[test]
fn heterogeneous_union_crosses_native_calls_without_boxing_each_injection() {
    let root = workspace("heterogeneous_union_native");
    let source = root.join("union.zrk");
    std::fs::write(
        &source,
        "import { stdout } from std.io;\n\
         type Value = Int32 | String;\n\
         fn identity(value: Value): Value { return value; }\n\
         fn apply(transform: Fn(Value) => Value, value: Value): Value { return transform(value); }\n\
         fn classify(value: Value): String { return match value { 42 => \"number\"; \"ready\" => \"text\"; _ => \"other\"; }; }\n\
         fn main(): Void { stdout.println(classify(identity(42))); stdout.println(classify(identity(\"ready\"))); stdout.println(classify(apply(identity, 42))); stdout.println(classify(apply(identity, \"ready\"))); }\n\
         main();\n",
    )
    .expect("write heterogeneous union source");
    let output = zirk("run", &source, "heterogeneous_union_native_run", &[]);
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "number\ntext\nnumber\ntext\n");
}

#[test]
fn structural_union_discriminants_narrow_before_field_reads() {
    let root = workspace("structural_union_discriminant_native");
    let source = root.join("shape_union.zrk");
    std::fs::write(
        &source,
        "import { stdout } from std.io;\n\
         type NumberEntry = { kind: \"number\"; value: Int32 };\n\
         type TextEntry = { kind: \"text\"; value: String };\n\
         type Entry = NumberEntry | TextEntry;\n\
         fn show(entry: Entry): Void {\n\
             if entry.kind == \"number\" { stdout.println(\"number {entry.value}\"); }\n\
             else if entry.kind == \"text\" { stdout.println(\"text {entry.value}\"); }\n\
         }\n\
         fn main(): Void {\n\
             inmut first: Entry = { kind: \"number\", value: 42 };\n\
             inmut second: Entry = { kind: \"text\", value: \"ready\" };\n\
             show(first); show(second);\n\
         }\n\
         main();\n",
    )
    .expect("write structural union source");
    let output = zirk(
        "run",
        &source,
        "structural_union_discriminant_native_run",
        &[],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "number 42\ntext ready\n");
}

#[test]
fn structural_union_three_alternatives_narrow_across_else_if() {
    let root = workspace("structural_union_three_alternatives_native");
    let source = root.join("shape_union.zrk");
    std::fs::write(
        &source,
        "import { stdout } from std.io;\n\
         type NumberEntry = { kind: \"number\"; value: Int32 };\n\
         type TextEntry = { kind: \"text\"; value: String };\n\
         type FlagEntry = { kind: \"flag\"; value: Boolean };\n\
         type Entry = NumberEntry | TextEntry | FlagEntry;\n\
         fn show(entry: Entry): Void {\n\
             if entry.kind == \"number\" { stdout.println(\"number {entry.value}\"); }\n\
             else if entry.kind == \"text\" { stdout.println(\"text {entry.value}\"); }\n\
             else if entry.kind == \"flag\" { stdout.println(\"flag {entry.value}\"); }\n\
         }\n\
         fn main(): Void {\n\
             inmut number: Entry = { kind: \"number\", value: 42 };\n\
             inmut text: Entry = { kind: \"text\", value: \"ready\" };\n\
             inmut flag: Entry = { kind: \"flag\", value: true };\n\
             show(number); show(text); show(flag);\n\
         }\n\
         main();\n",
    )
    .expect("write three-alternative structural union source");
    let output = zirk(
        "run",
        &source,
        "structural_union_three_alternatives_native_run",
        &[],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "number 42\ntext ready\nflag true\n"
    );
}

#[test]
fn structural_union_mixed_with_scalar_preserves_tag_and_managed_payload() {
    let root = workspace("structural_union_mixed_scalar_native");
    let source = root.join("shape_scalar_union.zrk");
    std::fs::write(
        &source,
        "import { stdout } from std.io;\n\
         type TextEntry = { kind: \"text\"; value: String };\n\
         type Entry = TextEntry | 42;\n\
         fn identity(entry: Entry): Entry { return entry; }\n\
         fn show(entry: Entry): String {\n\
             inmut result: Entry = identity(entry);\n\
             return match result { 42 => \"number\"; _ => result.value; };\n\
         }\n\
         fn main(): Void {\n\
             inmut text: Entry = { kind: \"text\", value: \"ready\" };\n\
             inmut number: Entry = 42;\n\
             stdout.println(show(text));\n\
             stdout.println(show(number));\n\
         }\n\
         main();\n",
    )
    .expect("write mixed structural union source");
    let output = zirk(
        "run",
        &source,
        "structural_union_mixed_scalar_native_run",
        &[],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "ready\nnumber\n");
}

#[test]
fn structural_intersection_object_literal_keeps_one_object_identity() {
    let root = workspace("structural_intersection_native");
    let source = root.join("shape_intersection.zrk");
    std::fs::write(
        &source,
        "import { stdout } from std.io;\n\
         type Named = { name: String };\n\
         type Numbered = { id: Int32 };\n\
         type IdentifiedPerson = Named & Numbered;\n\
         fn describe(value: IdentifiedPerson): String {\n\
             return \"{value.name}:{value.id}\";\n\
         }\n\
         fn main(): Void {\n\
             mut person: IdentifiedPerson = { name: \"Ada\", id: 7 };\n\
             mut same: IdentifiedPerson = person;\n\
             same.id = 8;\n\
             stdout.println(describe(person));\n\
         }\n\
         main();\n",
    )
    .expect("write structural intersection source");
    let output = zirk("run", &source, "structural_intersection_native_run", &[]);
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "Ada:8\n");
}

#[test]
fn open_template_generic_indexed_callback_executes_after_specialization() {
    let root = workspace("open_template_indexed_callback_native");
    let source = root.join("open_template.zrk");
    std::fs::write(
        &source,
        "import { stdout } from std.io;\n\
         fn on<T, K from String & keyof T>(value: T, event: \"{K}Changed\", new_value: T[K], callback: Fn(T[K]) => Void): Void { callback(new_value); }\n\
         fn main(): Void {\n\
             inmut person: { age: Int32; name: String } = { age: 42, name: \"Ada\" };\n\
             on(person, \"ageChanged\", person.age, (age): Void => { stdout.println(age); });\n\
         }\n\
         main();\n",
    )
    .expect("write open-template generic callback source");
    let output = zirk(
        "run",
        &source,
        "open_template_indexed_callback_native_run",
        &[],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "42\n");
}

#[test]
fn heterogeneous_union_round_trips_at_every_llvm_optimization_level() {
    use zirk_cli::driver::{CodegenOptimizationLevel, compile_with_optimization};

    let root = workspace("heterogeneous_union_optimization");
    let source = root.join("union.zrk");
    std::fs::write(
        &source,
        "import { stdout } from std.io;\n\
         type Value = Int32 | String;\n\
         fn identity(value: Value): Value { return value; }\n\
         fn apply(transform: Fn(Value) => Value, value: Value): Value { return transform(value); }\n\
         fn classify(value: Value): String { return match value { 42 => \"number\"; \"ready\" => \"text\"; _ => \"other\"; }; }\n\
         fn main(): Void { stdout.println(classify(identity(42))); stdout.println(classify(identity(\"ready\"))); stdout.println(classify(apply(identity, 42))); stdout.println(classify(apply(identity, \"ready\"))); }\n\
         main();\n",
    )
    .expect("write heterogeneous union source");

    let test_exe_dir = std::env::current_exe()
        .expect("test executable")
        .parent()
        .expect("test executable directory")
        .to_path_buf();
    let runtime_name = if cfg!(windows) {
        "zirk_runtime.lib"
    } else {
        "libzirk_runtime.a"
    };
    let runtime_source = test_exe_dir
        .parent()
        .expect("Cargo profile directory")
        .join(runtime_name);
    let runtime_target = test_exe_dir.join(runtime_name);
    std::fs::copy(runtime_source, runtime_target).expect("refresh runtime for compiler driver");

    for (label, level) in [
        ("none", CodegenOptimizationLevel::None),
        ("less", CodegenOptimizationLevel::Less),
        ("default", CodegenOptimizationLevel::Default),
        ("aggressive", CodegenOptimizationLevel::Aggressive),
    ] {
        let compilation = compile_with_optimization(&source, &root.join(label), level);
        let executable = compilation.executable.unwrap_or_else(|| {
            panic!(
                "{label} compilation failed:\n{}",
                compilation
                    .sink
                    .render(zirk_diagnostics::RenderStyle::Human)
            )
        });
        let output = Command::new(executable)
            .output()
            .expect("run compiled union");
        assert!(
            output.status.success(),
            "{label} run failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            normalize(&String::from_utf8_lossy(&output.stdout)),
            "number\ntext\nnumber\ntext\n",
            "{label}"
        );
    }
}

#[test]
fn the_executable_stays_small() {
    // How much the dead-code-elimination flag (`Self::dead_strip_flag`, or
    // rather `driver::dead_strip_flag`) recovers is genuinely
    // platform-dependent, and the threshold has to respect that rather than
    // pretend otherwise:
    //
    //   - macOS:   ld64's `-dead_strip` eliminates dead code per symbol, even
    //              within a single section — verified locally at ~450 KB.
    //   - Windows: LLVM emits COMDAT sections by default for this target
    //              triple, so `/OPT:REF` gets the same fine granularity.
    //   - Linux:   neither applies. The prebuilt `std` shipped by rustup has
    //              no per-function sections (verified by inspecting its
    //              object files), so `--gc-sections` can only discard whole
    //              object files — the same granularity archive linking
    //              already had before this fix. True section splitting there
    //              needs `-Z build-std` on nightly, out of reach on the
    //              stable toolchain this project pins. In practice this means
    //              Linux's own number tracks the *whole* `zirk-runtime`
    //              object's size, not what `hello.zrk` actually calls, and
    //              grows as the runtime does — it needs a much larger,
    //              separately-tracked threshold than the other two, which
    //              stay near what this one program actually calls regardless
    //              of how big the runtime as a whole gets.
    //
    // Each threshold is generous enough to pass today with real headroom,
    // while still catching the flag being removed entirely (which inflates
    // every platform by several times over, not by a rounding error).
    #[cfg(target_os = "linux")]
    const SIZE_LIMIT: u64 = 24 * 1024 * 1024;
    #[cfg(not(target_os = "linux"))]
    const SIZE_LIMIT: u64 = 5 * 1024 * 1024;
    let source = corpus("valid").join("hello.zrk");
    let dir = workspace("binary_size");
    let copied = dir.join("hello.zrk");
    std::fs::copy(&source, &copied).expect("copy the source");

    let build = TestCommand::new(compiler())
        .arg("build")
        .arg("hello.zrk")
        .current_dir(&dir)
        .output()
        .expect("run the compiler");
    assert!(
        build.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let executable = String::from_utf8_lossy(&build.stdout).trim().to_string();
    let executable = dir.join(&executable);
    let size = std::fs::metadata(&executable)
        .expect("the executable exists")
        .len();

    assert!(
        size < SIZE_LIMIT,
        "the executable grew to {} KB; dead-code elimination at link time may be missing",
        size / 1024
    );
}

#[test]
fn the_executable_stays_on_disk_after_run() {
    // Resolves an open question of the design: someone who ran their program
    // will most likely want to distribute it.
    let source = corpus("valid").join("hello.zrk");
    let dir = workspace("persists");
    let copied = dir.join("hello.zrk");
    std::fs::copy(&source, &copied).expect("copy the source");

    TestCommand::new(compiler())
        .arg("run")
        .arg("hello.zrk")
        .current_dir(&dir)
        .output()
        .expect("run the compiler");

    let executable = dir
        .join("build")
        .join(if cfg!(windows) { "hello.exe" } else { "hello" });
    assert!(executable.is_file(), "the executable must remain available");
}

// --- Invalid programs -------------------------------------------------------

/// Every invalid program is rejected, with a diagnostic that carries a cause.
#[test]
fn the_invalid_corpus_is_rejected_with_diagnostics() {
    let dir = corpus("invalid");
    let mut checked = 0;

    for entry in std::fs::read_dir(&dir).expect("read the corpus") {
        let path = entry.expect("corpus entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("zrk") {
            continue;
        }

        let name = path
            .file_stem()
            .expect("stem")
            .to_string_lossy()
            .into_owned();
        let output = zirk("run", &path, &format!("invalid_{name}"), &[]);

        assert_ne!(
            output.status, 0,
            "`{name}` should not have compiled.\nstdout:\n{}",
            output.stdout
        );
        assert!(
            output.stderr.contains("error["),
            "`{name}` failed without a diagnostic:\n{}",
            output.stderr
        );
        assert!(
            output.stderr.contains("= cause:"),
            "the diagnostic of `{name}` has no cause:\n{}",
            output.stderr
        );
        assert!(
            output.stdout.is_empty(),
            "`{name}` wrote to standard output despite failing"
        );

        checked += 1;
    }

    assert!(
        checked >= 10,
        "the corpus shrank unexpectedly: {checked} programs"
    );
}

#[test]
fn removed_concurrency_constructs_name_their_replacement() {
    for (name, construct) in [
        ("task_await_value", "task"),
        ("await_non_task", "await"),
        ("select_removed_construct", "select"),
        (
            "cancellation_shield_removed_construct",
            "cancellation shield",
        ),
    ] {
        let source = corpus("invalid").join(format!("{name}.zrk"));
        let output = zirk("run", &source, &format!("removed_{name}"), &[]);

        assert_ne!(output.status, 0, "`{name}` should not compile");
        assert!(
            output.stderr.contains("error[E0318]"),
            "`{name}` must use the removed-construct diagnostic:\n{}",
            output.stderr
        );
        assert!(
            output
                .stderr
                .contains(&format!("`{construct}` was removed")),
            "`{name}` must name the removed construct:\n{}",
            output.stderr
        );
    }
}

#[test]
fn pending_concurrency_types_report_the_phase_gate() {
    for name in [
        "thread_pending_type",
        "rwlock_pending_type",
        "semaphore_pending_type",
        "barrier_pending_type",
        "once_pending_type",
    ] {
        let source = corpus("invalid").join(format!("{name}.zrk"));
        let output = zirk("check", &source, &format!("pending_{name}"), &[]);

        assert_ne!(output.status, 0, "`{name}` should remain unavailable");
        assert!(
            output.stderr.contains("error[E0402]"),
            "`{name}` should use the pending-type diagnostic:\n{}",
            output.stderr
        );
        assert!(
            output
                .stderr
                .contains("exists in the language but arrives in Phase 5"),
            "`{name}` should identify its delivery phase:\n{}",
            output.stderr
        );
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn mutex_with_mutates_the_protected_payload_across_calls() {
    let source = corpus("valid").join("mutex_with_mutates_payload.zrk");
    let output = zirk("run", &source, "mutex_with_mutates_payload", &[]);
    assert_eq!(
        output.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(normalize(&output.stdout), "2\n");
}

#[test]
fn mutex_with_unlocks_after_source_exception_and_can_be_reacquired() {
    let source = corpus("valid").join("mutex_with_exception_unlock.zrk");
    let output = zirk("run", &source, "mutex_with_exception_unlock", &[]);
    assert_eq!(
        output.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(normalize(&output.stdout), "E_INVALID_ARGUMENT\n9\n");
}

#[test]
fn atomic_supported_type_is_accepted_and_unsupported_payload_is_rejected() {
    let supported = corpus("valid").join("atomic_supported_type.zrk");
    let output = zirk("check", &supported, "atomic_supported_type", &[]);
    assert_eq!(
        output.status, 0,
        "Atomic<Int32> is a supported type:\n{}",
        output.stderr
    );

    let unsupported = corpus("invalid").join("atomic_unsupported_payload.zrk");
    let output = zirk("check", &unsupported, "atomic_unsupported_payload", &[]);
    assert_ne!(output.status, 0, "Atomic<String> must be rejected");
    assert!(
        output.stderr.contains("error[E0403]") || output.stderr.contains("error[E0402]"),
        "unsupported Atomic payload should fail type checking:\n{}",
        output.stderr
    );
    assert!(output.stdout.is_empty());

    let ordering = corpus("invalid").join("atomic_weak_order_requires_unsafe.zrk");
    let output = zirk("check", &ordering, "atomic_weak_order_requires_unsafe", &[]);
    assert_ne!(output.status, 0, "weaker atomic ordering requires unsafe");
    assert!(
        output
            .stderr
            .contains("non-sequentially-consistent atomic ordering"),
        "ordering violation should be diagnosed at the CLI boundary:\n{}",
        output.stderr
    );
    assert!(output.stdout.is_empty());
}

#[test]
fn concurrent_protect_requires_non_suspending_cleanup() {
    let invalid = corpus("invalid").join("concurrent_protect_suspension_rejected.zrk");
    let output = zirk("check", &invalid, "protect_suspension_rejected", &[]);
    assert_ne!(output.status, 0, "suspending cleanup must be rejected");
    assert!(
        output.stderr.contains("error[E0483]"),
        "suspending cleanup should retain the guard diagnostic:\n{}",
        output.stderr
    );
    assert!(output.stdout.is_empty());

    let valid = corpus("valid").join("concurrent_protect_cleanup.zrk");
    let expected = std::fs::read_to_string(valid.with_extension("out"))
        .expect("valid cleanup fixture has expected output");
    let output = zirk("run", &valid, "protect_cleanup", &[]);
    assert_eq!(
        output.status, 0,
        "synchronous cleanup should run:\n{}",
        output.stderr
    );
    assert_eq!(normalize(&output.stdout), normalize(&expected));
}

#[test]
fn thread_run_executes_managed_callback_and_returns_its_result() {
    for fixture in ["thread_run_managed_result", "thread_run_throwable"] {
        let source = corpus("valid").join(format!("{fixture}.zrk"));
        let expected = std::fs::read_to_string(source.with_extension("out"))
            .expect("managed Thread.run fixture has expected output");
        let output = zirk("run", &source, fixture, &[]);
        assert_eq!(output.status, 0, "{fixture}: {}", output.stderr);
        assert_eq!(normalize(&output.stdout), normalize(&expected), "{fixture}");
    }
}

#[test]
fn thread_run_preserves_ownership_diagnostics() {
    for (fixture, ownership_code) in [
        ("thread_run_mutable_capture", "E0430"),
        ("thread_run_pointer_result", "E0482"),
    ] {
        let source = corpus("invalid").join(format!("{fixture}.zrk"));
        let output = zirk(
            "check",
            &source,
            &format!("thread_run_security_{fixture}"),
            &[],
        );

        assert_ne!(output.status, 0, "{fixture} must remain rejected");
        let ownership_reported = output.stderr.contains(&format!("error[{ownership_code}]"))
            || (fixture == "thread_run_mutable_capture" && output.stderr.contains("mutable alias"));
        assert!(
            ownership_reported,
            "{fixture} must report its ownership failure as well:\n{}",
            output.stderr
        );
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn thread_run_checks_effects_and_accepts_complete_callbacks() {
    for (fixture, forbidden_effect) in [
        ("thread_run_transitive_channel_effect", "E0484"),
        ("thread_run_try_channel", "E0484"),
        ("thread_run_transitive_unsafe_effect", "E0484"),
    ] {
        let source = corpus("invalid").join(format!("{fixture}.zrk"));
        let output = zirk("check", &source, &format!("thread_effect_{fixture}"), &[]);
        assert_ne!(output.status, 0, "{fixture} must remain rejected");
        assert!(
            output
                .stderr
                .contains(&format!("error[{forbidden_effect}]")),
            "{fixture} must preserve the effect diagnostic alongside the gate:\n{}",
            output.stderr
        );
        assert!(output.stdout.is_empty());
    }

    let source = corpus("valid").join("thread_run_managed_result.zrk");
    let output = zirk("check", &source, "thread_pure_callback_check", &[]);
    assert_eq!(output.status, 0, "{}", output.stderr);
}

#[test]
fn concurrent_boundary_fixtures_reject_invalid_result_and_thunk_types() {
    for (fixture, expected_code) in [
        ("concurrent_of_heterogeneous_results", "E0403"),
        ("concurrent_each_void_result", "E0403"),
        ("concurrent_each_settled_void_result", "E0403"),
        ("concurrent_each_non_collection", "E0403"),
        ("concurrent_each_nontransferable_result", "E0482"),
        ("concurrent_each_nested_mutable_element", "E0482"),
    ] {
        let source = corpus("invalid").join(format!("{fixture}.zrk"));
        let output = zirk(
            "check",
            &source,
            &format!("concurrent_boundary_{fixture}"),
            &[],
        );
        assert_ne!(output.status, 0, "{fixture} must be rejected");
        assert!(
            output.stderr.contains(&format!("error[{expected_code}]")),
            "{fixture} must fail at its source type boundary:\n{}",
            output.stderr
        );
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn ownership_boundary_corpus_covers_each_exercisable_api_boundary() {
    for (fixture, expected_code) in [
        ("spawn_mutable_capture", "E0430"),
        ("spawn_nontransferable_result", "E0482"),
        ("channel_nontransferable_send", "E0482"),
        ("channel_nontransferable_receive", "E0482"),
        ("timer_mutable_capture", "E0430"),
        ("timer_nontransferable_result", "E0482"),
        ("parallel_nontransferable_result", "E0482"),
        ("concurrent_of_mutable_capture", "E0430"),
        ("concurrent_of_nontransferable_result", "E0482"),
        ("concurrent_each_mutable_capture", "E0430"),
        ("concurrent_detach_mutable_capture", "E0430"),
        ("parallel_boundary_alias", "E0430"),
    ] {
        let source = corpus("invalid").join(format!("{fixture}.zrk"));
        let output = zirk(
            "check",
            &source,
            &format!("ownership_boundary_{fixture}"),
            &[],
        );
        assert_ne!(output.status, 0, "{fixture} must be rejected");
        assert!(
            output.stderr.contains(&format!("error[{expected_code}]")),
            "{fixture} must report its boundary ownership error {expected_code}:\n{}",
            output.stderr
        );
        assert!(
            output.stdout.is_empty(),
            "{fixture} unexpectedly wrote stdout"
        );
    }
}

#[test]
fn service_source_callbacks_register_ready_and_shutdown_cleanly() {
    for fixture in [
        "application_spawn_service_lambda",
        "application_spawn_service_named",
        "application_spawn_service_capacity_catch",
        "application_spawn_service_ready_lifecycle_error",
    ] {
        let source = corpus("valid").join(format!("{fixture}.zrk"));
        let output = zirk("run", &source, fixture, &[]);
        assert_eq!(output.status, 0, "{fixture}: {}", output.stderr);
        let expected = match fixture {
            "application_spawn_service_capacity_catch" => "E_SERVICE_CAPACITY\n",
            "application_spawn_service_ready_lifecycle_error" => "E_SERVICE_LIFECYCLE\n",
            _ => "ready\n",
        };
        assert_eq!(normalize(&output.stdout), expected, "{fixture}");
    }
}

#[test]
fn service_callback_shape_ownership_capability_and_namespace_are_checked() {
    for (fixture, code) in [
        ("application_spawn_service_wrong_signature", "E0403"),
        ("application_spawn_service_mutable_capture", "E0430"),
        ("service_context_ready_outside_callback", "E0403"),
    ] {
        let source = corpus("invalid").join(format!("{fixture}.zrk"));
        let output = zirk("check", &source, fixture, &[]);
        assert_ne!(output.status, 0, "{fixture} must be rejected");
        assert!(
            output.stderr.contains(&format!("error[{code}]")),
            "{fixture}: {}",
            output.stderr
        );
        assert!(output.stdout.is_empty());
    }

    let source = corpus("invalid").join("application_namespace_shadowed.zrk");
    let output = zirk("check", &source, "application_namespace_shadowed", &[]);
    assert_ne!(
        output.status, 0,
        "a shadowed application name is an ordinary value"
    );
    assert!(
        !output.stderr.contains("type-checked but not lowered"),
        "shadowing must disable the builtin: {}",
        output.stderr
    );
    assert!(output.stdout.is_empty());
}

#[test]
fn concurrent_each_collection_requires_strict_deep_share_ownership() {
    for fixture in [
        "concurrent_each_mutable_list",
        "concurrent_each_inline_list",
    ] {
        let source = corpus("invalid").join(format!("{fixture}.zrk"));
        let output = zirk("check", &source, &format!("each_ownership_{fixture}"), &[]);

        assert_ne!(
            output.status, 0,
            "{fixture} must fail the ownership boundary"
        );
        assert!(
            output.stderr.contains("error[E0482]"),
            "{fixture} must fail with the ownership diagnostic:\n{}",
            output.stderr,
        );
        assert!(output.stdout.is_empty());
    }

    let strict = corpus("valid").join("concurrent_each_ordered.zrk");
    let output = zirk("check", &strict, "each_ownership_strict_list", &[]);
    assert_eq!(
        output.status, 0,
        "a deeply shareable strict binding is supported:\n{}",
        output.stderr
    );
    assert!(!output.stderr.contains("error[E0424]"), "{}", output.stderr);
}

#[test]
fn concurrent_first_wrong_arity_has_a_specific_diagnostic() {
    let source = corpus("invalid").join("concurrent_first_wrong_arity.zrk");
    let output = zirk("check", &source, "first_wrong_arity", &[]);
    assert_ne!(output.status, 0);
    assert!(output.stderr.contains("error[E0406]"), "{}", output.stderr);
    assert!(
        output
            .stderr
            .contains("`Concurrent.first()` takes no arguments"),
        "{}",
        output.stderr
    );
    assert!(!output.stderr.contains("E0424"), "{}", output.stderr);
}

#[test]
fn diagnostics_go_to_standard_error() {
    // They must never mix with the output of the compiled program.
    let source = corpus("invalid").join("type_mismatch.zrk");
    let output = zirk("run", &source, "stderr_only", &[]);

    assert!(output.stdout.is_empty());
    assert!(output.stderr.contains("error["));
}

#[test]
fn structured_output_is_available() {
    let source = corpus("invalid").join("type_mismatch.zrk");
    let output = zirk("run", &source, "json", &["--json"]);

    assert!(output.stderr.starts_with('['), "{}", output.stderr);
    assert!(output.stderr.contains("\"severity\":\"error\""));
    assert!(output.stderr.contains("\"code\":"));
    assert!(output.stderr.contains("\"line\":"));
}

// --- Colour -----------------------------------------------------------------

#[test]
fn piped_output_carries_no_colour() {
    // `ZIRK_COMPILER_SPEC.md` section 9 requires deterministic output. A test,
    // a pipe or a tool reading the diagnostics must get exactly the text.
    let source = corpus("invalid").join("type_mismatch.zrk");
    let output = zirk("run", &source, "no_colour_piped", &[]);

    assert!(
        !output.stderr.contains('\x1b'),
        "escape sequences leaked into a redirected output:\n{:?}",
        output.stderr
    );
}

#[test]
fn colour_can_be_requested_explicitly() {
    let source = corpus("invalid").join("type_mismatch.zrk");
    let output = zirk("run", &source, "colour_always", &["--color=always"]);

    assert!(output.stderr.contains('\x1b'), "{:?}", output.stderr);
}

#[test]
fn colour_can_be_disabled_explicitly() {
    let source = corpus("invalid").join("type_mismatch.zrk");
    let output = zirk("run", &source, "colour_never", &["--color=never"]);

    assert!(!output.stderr.contains('\x1b'));
}

#[test]
fn colour_does_not_change_what_the_diagnostic_says() {
    let source = corpus("invalid").join("type_mismatch.zrk");
    let plain = zirk("run", &source, "colour_cmp_plain", &["--color=never"]);
    // Use the same workspace path for both runs: source locations are part of
    // the diagnostic text, and the colour flag must be the only difference.
    let colored = zirk("run", &source, "colour_cmp_plain", &["--color=always"]);

    assert_eq!(
        strip_ansi(&colored.stderr),
        plain.stderr,
        "colour adds emphasis, it must not change the text"
    );
}

#[test]
fn the_structured_form_stays_parseable() {
    // An escape sequence inside a JSON string would break whoever reads it.
    let source = corpus("invalid").join("type_mismatch.zrk");
    let output = zirk(
        "run",
        &source,
        "json_no_colour",
        &["--json", "--color=always"],
    );

    assert!(!output.stderr.contains('\x1b'), "{:?}", output.stderr);
    assert!(output.stderr.starts_with('['));
}

/// Removes ANSI escape sequences from a text.
fn strip_ansi(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();

    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        for c in chars.by_ref() {
            if c.is_ascii_alphabetic() {
                break;
            }
        }
    }
    out
}

// --- CLI behaviour ----------------------------------------------------------

#[test]
fn a_missing_file_produces_a_diagnostic() {
    let dir = workspace("missing_file");
    let output = TestCommand::new(compiler())
        .arg("run")
        .arg("does_not_exist.zrk")
        .current_dir(&dir)
        .output()
        .expect("run the compiler");

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("error["));
}

#[test]
fn several_files_state_the_phase_they_arrive_in() {
    let dir = workspace("several_files");
    let output = TestCommand::new(compiler())
        .arg("build")
        .arg("a.zrk")
        .arg("b.zrk")
        .current_dir(&dir)
        .output()
        .expect("run the compiler");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("Phase 6"), "{stderr}");
}

#[test]
fn help_and_version_succeed() {
    for flag in ["--help", "--version", "--list-targets"] {
        let output = TestCommand::new(compiler())
            .arg(flag)
            .output()
            .expect("run the compiler");
        assert!(output.status.success(), "`zirk {flag}` failed");
        assert!(!output.stdout.is_empty());
    }
}

#[test]
fn init_yes_creates_canonical_defaults_and_never_overwrites() {
    let project = workspace("init_yes_cli");
    let first = TestCommand::new(compiler())
        .args(["init", "-y"])
        .current_dir(&project)
        .output()
        .expect("initialize with defaults");
    assert!(
        first.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    let manifest_path = project.join(".zkinit");
    let original = std::fs::read(&manifest_path).expect("initializer creates `.zkinit`");
    let manifest = String::from_utf8_lossy(&original);
    assert!(manifest.contains("version: \"0.1.0\""));
    assert!(manifest.contains("type: application"));
    assert!(manifest.contains("entry: \"src/main.zrk\""));
    assert!(manifest.contains("source \"src\";"));
    assert!(!manifest.contains("build_targets"));
    assert!(!project.join("src").exists());
    assert_eq!(std::fs::read_dir(&project).unwrap().count(), 1);

    let second = TestCommand::new(compiler())
        .args(["init", "-y"])
        .current_dir(&project)
        .output()
        .expect("refuse to replace an existing manifest");
    assert!(!second.status.success());
    assert_eq!(std::fs::read(&manifest_path).unwrap(), original);
}

#[test]
fn init_without_tty_requires_yes_and_writes_nothing() {
    let project = workspace("init_without_tty");
    let output = TestCommand::new(compiler())
        .arg("init")
        .current_dir(&project)
        .output()
        .expect("reject interactive init without a terminal");
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("interactive `zirk init` needs a terminal")
    );
    assert!(!project.join(".zkinit").exists());
    assert_eq!(std::fs::read_dir(&project).unwrap().count(), 0);
}

// --- Crates of several files ------------------------------------------------

/// Writes a crate of several files and compiles its entry point.
fn crate_of(name: &str, files: &[(&str, &str)]) -> Output {
    let dir = workspace(name);

    for (path, contents) in files {
        let target = dir.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).expect("create the directory");
        }
        if path == &files[0].0 {
            write_entry(&target, contents).expect("write the entry source");
        } else {
            std::fs::write(&target, contents).expect("write the source");
        }
    }

    let output = TestCommand::new(compiler())
        .arg("run")
        .arg(files[0].0)
        .current_dir(&dir)
        .output()
        .expect("run the compiler");

    Output {
        status: output.status.code().unwrap_or(-1),
        stdout: normalize(&String::from_utf8_lossy(&output.stdout)),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Runs a one-file crate while supplying deterministic process stdin.
fn crate_of_with_input(name: &str, source: &str, input: &[u8]) -> Output {
    let dir = workspace(name);
    write_entry(dir.join("main.zrk"), source).expect("write the source");
    let mut child = TestCommand::new(compiler())
        .args(["run", "main.zrk"])
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the compiler");
    child
        .stdin
        .as_mut()
        .expect("piped stdin")
        .write_all(input)
        .expect("write process stdin");
    let output = child.wait_with_output().expect("wait for the compiler");
    Output {
        status: output.status.code().unwrap_or(-1),
        stdout: normalize(&String::from_utf8_lossy(&output.stdout)),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[test]
fn concurrent_of_terminals_compile_with_inferred_bindings_in_every_position() {
    let output = crate_of(
        "concurrent_of_inferred_terminals",
        &[(
            "main.zrk",
            r#"import { stdout } from std.io;
fn show(value: Int32): Void { stdout.println(value); }
inmut first = Concurrent.of((): Int32 => 1, (): Int32 => 1).first();
stdout.println(first);
inmut bounded = Concurrent.of((): Int32 => 2, (): Int32 => 2).within(5s).first();
stdout.println(bounded + 1);
inmut nullable: Int32? = Concurrent.of((): Int32 => 4, (): Int32 => 4).first();
stdout.println(nullable ?? 0);
stdout.println(Concurrent.of((): String => "a", (): String => "a").first());
show(Concurrent.of((): Int32 => 5, (): Int32 => 5).first());
Concurrent.of((): Int32 => 6, (): Int32 => 6).first();
Concurrent.of((): Int32 => 7, (): Int32 => 7).settled();
inmut outcomes = Concurrent.of((): Int32 => 8, (): Int32 => 8).settled();
stdout.println(outcomes.length);
inmut::strict values: List<Int32> = [1, 2, 3];
inmut mapped = Concurrent.each(values, (value: Int32): Int32 => value * 2);
stdout.println(mapped[2]);
inmut settled = Concurrent.each_settled(values, (value: Int32): Int32 => value);
stdout.println(settled.length);
"#,
        )],
    );
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert_eq!(output.stdout, "1\n3\n4\na\n5\n2\n6\n3\n");
}

#[test]
fn tuple_match_reports_missing_combinations_and_unreachable_arms() {
    let cases = [
        (
            "match (a, b) { (true, true) => {}, (true, false) => {}, (false, true) => {} }",
            "no arm matches: (false, false)",
        ),
        (
            "match c { C.Empty => {}, C.Full((0, _)) => {}, C.Full((_, true)) => {} }",
            "no arm matches: C.Full((_, false))",
        ),
        (
            "match (a, b) { (true, _) => {}, (false, _) => {}, (_, true) => {} }",
            "this match arm is unreachable",
        ),
        (
            "match t { (0, x) => {}, (1, y) => {} }",
            "no arm matches: (_, _)",
        ),
    ];
    for (index, (body, expected)) in cases.into_iter().enumerate() {
        let source = format!(
            "enum C {{ Empty, Full(value: Tuple<Int32, Boolean>) }}\n\
             fn f(a: Boolean, b: Boolean, c: C, t: Tuple<Int32, Int32>): Void {{ {body} }}\n"
        );
        let output = crate_of(
            &format!("tuple_match_diagnostic_{index}"),
            &[("main.zrk", &source)],
        );
        assert_ne!(output.status, 0, "{body}");
        assert!(
            output.stderr.contains(expected),
            "{body}\n{}",
            output.stderr
        );
    }
}

#[test]
fn declarations_reject_tuple_patterns_over_nullable_values_at_any_depth() {
    let cases = [
        "inmut (a, b) = pick(0);",
        "inmut ((a, b), c) = (pick(0), 7);",
        "inmut (((a, b), d), c) = ((pick(0), 1), 7);",
        "inmut [(a, b), ...rest] = [pick(0)];",
    ];
    for (index, declaration) in cases.into_iter().enumerate() {
        let source = format!(
            "fn pick(n: Int32) {{ if n == 0 {{ return null; }} return (n, n); }}\n{declaration}\n"
        );
        let output = crate_of(
            &format!("nullable_tuple_declaration_{index}"),
            &[("main.zrk", &source)],
        );
        assert_ne!(output.status, 0, "{declaration}");
        assert!(
            output
                .stderr
                .contains("a variable declaration must use an irrefutable pattern"),
            "{declaration}\n{}",
            output.stderr
        );
    }
}

#[test]
fn tuple_elements_may_open_blocks_of_their_own() {
    let output = crate_of(
        "tuple_elements_with_guards",
        &[(
            "main.zrk",
            r#"import { stdout } from std.io;
fn pair(n: Int32): Tuple<Int32, Int32> { return (n, n + 1); }
match pair(1) { (a, b) => stdout.println(a * 10 + b), }
"#,
        )],
    );
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert_eq!(output.stdout, "12\n");
}

#[test]
fn generic_free_function_is_monomorphized_and_executes() {
    let output = crate_of(
        "generic_free_function_monomorphization",
        &[(
            "main.zrk",
            r#"import { stdout } from std.io;
fn identity<T>(value: T): T { return value; }
fn main(): Void {
    mut value: Int32 = identity<Int32>(42);
    stdout.println(value);
    mut text: String = identity<String>("zirk");
    stdout.println(text);
}"#,
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "42\nzirk\n");
}

#[test]
fn generic_function_defaults_work_for_inferred_explicit_and_defaulted_types() {
    let output = crate_of(
        "generic_function_defaults",
        &[(
            "main.zrk",
            r#"import { stdout } from std.io;
fn preserve<T>(value: T, label: String = "default label"): T { return value; }
fn defaulted<T = Int32>(label: String = "default type and value"): String { return label; }
fn main(): Void {
    stdout.println(preserve(42));
    stdout.println(preserve<String>("explicit"));
    stdout.println(defaulted());
    stdout.println(defaulted<String>("explicit type"));
}"#,
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "42\nexplicit\ndefault type and value\nexplicit type\n"
    );
}

#[test]
fn generic_function_bodies_specialize_nested_generic_calls() {
    let output = crate_of(
        "generic_nested_function_specialization",
        &[(
            "main.zrk",
            r#"import { stdout } from std.io;
fn identity<T>(value: T): T { return value; }
fn relay<T>(value: T): T { return identity(value); }
fn wrap<T>(value: T): T { return relay(value); }
fn preserve_list<T>(values: List<T>): List<T> { return identity(values); }
fn main(): Void {
    stdout.println(wrap(42));
    stdout.println(wrap<String>("zirk"));
    mut values: List<Int32> = List(7);
    mut preserved: List<Int32> = preserve_list<Int32>(values);
    stdout.println(preserved[0]);
}"#,
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "42\nzirk\n7\n");
}

#[test]
fn generic_free_function_specializes_nested_collection_types() {
    let output = crate_of(
        "generic_nested_collection_specialization",
        &[(
            "main.zrk",
            r#"import { stdout } from std.io;
fn preserve<T>(values: List<T>): List<T> { return values; }
fn main(): Void {
    mut original: List<Int32> = [42];
    mut copied: List<Int32> = preserve<Int32>(original);
    stdout.println(copied[0]);
}"#,
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "42\n");
}

#[test]
fn generic_function_dispatches_static_contract_method_after_specialization() {
    let output = crate_of(
        "generic_static_contract_dispatch",
        &[(
            "main.zrk",
            r#"import { stdout } from std.io;
contract EnvironmentParsable<T> { static parse(text: String): T; }
class Port implements EnvironmentParsable<Port> {
    value: String;
    construct(value: String) { this.value = value; }
    static parse(text: String): Port { return Port(text); }
}

fn parse_value<T from EnvironmentParsable<T>>(text: String): T {
    return T.parse(text);
}
fn main(): Void {
    mut port: Port = parse_value<Port>("zirk");
    stdout.println(port.value);
}"#,
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "zirk\n");
}

#[test]
fn generic_static_contract_can_return_and_destructure_result() {
    let output = crate_of(
        "generic_static_contract_result_dispatch",
        &[(
            "main.zrk",
            r#"import { stdout } from std.io;
contract Parsable<T> { static parse(text: String): Result<T, String>; }
class Port implements Parsable<Port> {
    value: String;
    construct(value: String) { this.value = value; }
    static parse(text: String): Result<Port, String> { return Ok(Port(text)); }
}
fn parse_value<T from Parsable<T>>(text: String): Result<T, String> {
    return match T.parse(text) {
        Ok(value) => Ok<T, String>(value);
        Error(error) => Error<T, String>(error);
    };
}
fn main(): Void {
    match parse_value<Port>("zirk") {
        Ok(port) => stdout.println(port.value);
        Error(error) => stdout.println(error);
    }
}"#,
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "zirk\n");
}

#[test]
fn generic_static_method_is_monomorphized_and_executes() {
    let output = crate_of(
        "generic_static_method_monomorphization",
        &[(
            "main.zrk",
            r#"import { stdout } from std.io;
class Parser {
    static identity<T>(value: T): T { return value; }
}

fn main(): Void {
    mut value: Int32 = Parser.identity<Int32>(42);
    stdout.println(value);
    mut text: String = Parser.identity<String>("zirk");
    stdout.println(text);
}"#,
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "42\nzirk\n");
}

#[test]
fn generic_instance_method_is_monomorphized_and_executes() {
    let output = crate_of(
        "generic_instance_method_monomorphization",
        &[(
            "main.zrk",
            r#"import { stdout } from std.io;
class Echo {
    identity<T>(value: T): T { return value; }
}
fn main(): Void {
    mut echo = Echo();
    mut value: Int32 = echo.identity(42);
    stdout.println(value);
    mut text: String = echo.identity("zirk");
    stdout.println(text);
}"#,
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "42\nzirk\n");
}

#[test]
fn open_template_generic_contract_method_dispatches_specialization() {
    let output = crate_of(
        "open_template_contract_method_dispatch",
        &[(
            "main.zrk",
            r#"import { stdout } from std.io;
type Person = { age: Int32; name: String; };
contract Watched<T> {
    on<K from String & keyof T>(event: "{K}Changed", callback: Fn(T[K]) => Void): Void;
}

class PersonWatcher implements Watched<Person> {
    on<K from String & keyof Person>(event: "{K}Changed", callback: Fn(Person[K]) => Void): Void {
        stdout.println("called");
    }
}
fn attach(person: Watched<Person>): Void {
    person.on("ageChanged", (age): Void => { stdout.println(age); });
    person.on("nameChanged", (name): Void => { stdout.println(name); });
}
fn main(): Void {
    mut watcher: Watched<Person> = PersonWatcher();
    attach(watcher);
}"#,
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "called\ncalled\n");
}

#[test]
fn open_template_generic_contract_dispatches_across_package_source_boundary() {
    let dir = workspace("open_template_contract_package_boundary");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("dep/src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"app\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.math: { from: \"path:dep\"; version: \"^1\"; } }\n",
    )
    .unwrap();
    write_entry(
        dir.join("src/main.zrk"),
        r#"import { math } from acme.math;
import { stdout } from std.io;
fn main(): Void {
    stdout.println(math.demo());
}
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/.zkinit"),
        "project { name: \"acme.math\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/package.zrk"),
        "package acme.math;\nshare mod math from \"./math\";",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/math.zrk"),
        r#"share type Person = { age: Int32; name: String; };
import { stdout } from std.io;
share contract Watched<T> {
    on<K from String & keyof T>(event: "{K}Changed", callback: Fn(T[K]) => Void): Void;
}
share class PersonWatcher implements Watched<Person> {
    on<K from String & keyof Person>(event: "{K}Changed", callback: Fn(Person[K]) => Void): Void {
        stdout.println("called");
    }
}
share fn demo(): Int32 {
    mut watcher: Watched<Person> = PersonWatcher();
    watcher.on("ageChanged", (age): Void => { stdout.println(age); });
    watcher.on("nameChanged", (name): Void => { stdout.println(name); });
    return 42;
}"#,
    )
    .unwrap();

    let package_build = TestCommand::new(compiler())
        .args(["build", "."])
        .current_dir(dir.join("dep"))
        .output()
        .expect("build the package exporting the generic contract");
    assert_eq!(
        package_build.status.code(),
        Some(0),
        "package build stderr:\n{}",
        String::from_utf8_lossy(&package_build.stderr)
    );
    let contract_metadata: serde_json::Value = serde_json::from_slice(
        &std::fs::read(dir.join("dep/build/generic-contract-metadata.zkc")).unwrap(),
    )
    .expect("compiled generic contract metadata");
    assert!(
        contract_metadata["contracts"]
            .as_object()
            .is_some_and(|contracts| contracts.keys().any(|key| key.ends_with("::Watched"))),
        "the compiled package exports the generic contract fingerprint: {contract_metadata}"
    );

    let package_manifest = zirk_cli::project::read_manifest(&dir.join("dep/.zkinit")).unwrap();
    let package_hash =
        zirk_cli::project::package_integrity_hash(&dir.join("dep"), &package_manifest).unwrap();
    std::fs::write(
        dir.join("zirk.lock"),
        zirk_cli::project::format_lockfile(&zirk_cli::project::Lockfile {
            packages: [(
                "acme.math".into(),
                zirk_cli::project::LockedPackage {
                    name: "acme.math".into(),
                    version: package_manifest.version,
                    source: "local".into(),
                    locator: "path:dep".into(),
                    revision: None,
                    registry_identity: None,
                    signing_key_id: None,
                    hash: format!("sha256:{package_hash}"),
                    package_root: "src/package.zrk".into(),
                },
            )]
            .into(),
        }),
    )
    .unwrap();

    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&dir)
        .output()
        .expect("run generic contract method from a source dependency");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "called\ncalled\n42\n"
    );

    let contract_fingerprints = contract_metadata["contracts"]
        .as_object()
        .expect("generic contract fingerprint map");
    let contract_identity = contract_fingerprints
        .keys()
        .next()
        .expect("one exported generic contract")
        .clone();
    let mut stale_metadata = contract_metadata;
    stale_metadata["contracts"][&contract_identity] = serde_json::Value::String("00".repeat(32));
    std::fs::write(
        dir.join("dep/build/generic-contract-metadata.zkc"),
        serde_json::to_vec(&stale_metadata).unwrap(),
    )
    .unwrap();
    let stale_client = TestCommand::new(compiler())
        .args(["build", "."])
        .current_dir(&dir)
        .output()
        .expect("validate stale generic contract metadata");
    assert_ne!(stale_client.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&stale_client.stderr);
    assert!(
        stderr.contains("incompatible generic contract"),
        "stale contract metadata was not rejected before emission:\n{stderr}"
    );
}
#[test]
fn generic_static_method_substitutes_nested_result_types() {
    let output = crate_of(
        "generic_static_nested_result_specialization",
        &[(
            "main.zrk",
            r#"import { stdout } from std.io;
class Parser {
    static wrap<T>(value: T): Result<T, String> { return Ok(value); }
}
fn main(): Void {
    mut result: Result<Int32, String> = Parser.wrap<Int32>(42);
    match result {
        Ok(value) => stdout.println(value);
        Error(error) => stdout.println(error);
    }
}"#,
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "42\n");
}

#[test]
fn a_crate_of_several_files_compiles_and_runs() {
    let output = crate_of(
        "modules_shared",
        &[
            (
                "main.zrk",
                "import { stdout } from std.io;\n\
                 import { Role, describe } from \"./domain/user\";\n\
                 fn main(): Void {\n\
                 stdout.println(describe(Role.Admin));\n\
                 stdout.println(describe(Role.Guest));\n\
                 }\n",
            ),
            (
                "domain/user.zrk",
                "share enum Role { Admin, Guest }\n\
                 share fn describe(r: Role): String {\n\
                 return match r {\n\
                 Role.Admin => \"administrador\",\n\
                 Role.Guest => \"invitado\"\n\
                 };\n\
                 }\n",
            ),
        ],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "administrador\ninvitado\n");
}

#[test]
fn a_standard_package_module_compiles_and_runs_through_the_native_backend() {
    let output = crate_of(
        "standard_package_native",
        &[(
            "main.zrk",
            "import { stdout } from std.io;\nfn main(): Void { println(\"package native\"); }",
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "package native\n");
}

#[test]
fn standard_http_methods_and_extension_statuses_run_natively() {
    let output = crate_of(
        "standard_http_values_native",
        &[(
            "main.zrk",
            "import { HTTP, HTTPError, HTTPHeaders, HTTPMethod, HTTPStatus, URL } from std.http;\n\
             import { stdout } from std.io;\n\
             fn main(): Void {\n\
                 mut method: HTTPMethod = HTTPMethod.Query;\n\
                 mut query_is_safe: Boolean = method.is_safe;\n\
                 mut query_is_idempotent: Boolean = method.is_idempotent;\n\
                 mut post: HTTPMethod = HTTPMethod.Post;\n\
                 mut status: HTTPStatus = HTTPStatus.Ok;\n\
                 mut status_code: Int32 = status.code;\n\
                 mut extension: HTTPStatus = HTTPStatus.Unknown(499);\n\
                 mut extension_code: Int32 = extension.code;\n\
                 mut payload_code: Int32 = match extension {\n\
                     HTTPStatus.Unknown(value) => value;\n\
                     _ => 0;\n\
                 };\n\
                 stdout.println(method);\n\
                 stdout.println(HTTP.method_name(HTTPMethod.Query));\n\
                 stdout.println(HTTP.method_name(HTTPMethod.Patch));\n\
                 stdout.println(HTTP.method_name(HTTPMethod.Get));\n\
                 stdout.println(HTTP.method_name(HTTPMethod.Head));\n\
                 stdout.println(HTTP.method_name(HTTPMethod.Post));\n\
                 stdout.println(HTTP.method_name(HTTPMethod.Put));\n\
                 stdout.println(HTTP.method_name(HTTPMethod.Delete));\n\
                 stdout.println(HTTP.method_name(HTTPMethod.Options));\n\
                 stdout.println(HTTP.method_name(HTTPMethod.Connect));\n\
                 stdout.println(HTTP.method_name(HTTPMethod.Trace));\n\
                 match URL.parse(\"http://127.0.0.1:1/tunnel\") { Ok(url) => { mut empty: Array<Byte> = []; match HTTP.request(HTTPMethod.Connect, url, empty, HTTPHeaders.create()) { Error(error) => match error { HTTPError.UnsupportedMethod => stdout.println(\"CONNECT requires a tunnel API\"); _ => stdout.println(\"CONNECT returned the wrong error\"); }; Ok(_) => stdout.println(\"CONNECT unexpectedly opened\"); } } Error(_) => stdout.println(\"CONNECT test URL invalid\"); }\n\
                 stdout.println(HTTPMethod.Query.is_safe);\n\
                 stdout.println(query_is_safe);\n\
                 stdout.println(query_is_idempotent);\n\
                 stdout.println(post.is_safe);\n\
                 stdout.println(post.is_idempotent);\n\
                 stdout.println(status_code);\n\
                 stdout.println(status.value);\n\
                 stdout.println(status.is_success);\n\
                 stdout.println(extension_code);\n\
                 stdout.println(extension.is_client_error);\n\
                 stdout.println(extension.is_server_error);\n\
                 stdout.println(payload_code);\n\
             }",
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "Query\nQUERY\nPATCH\nGET\nHEAD\nPOST\nPUT\nDELETE\nOPTIONS\nCONNECT\nTRACE\nCONNECT requires a tunnel API\ntrue\ntrue\ntrue\nfalse\nfalse\n200\n200\ntrue\n499\ntrue\nfalse\n499\n"
    );
}

#[test]
fn invalid_named_http_methods_fail_before_permission_lookup() {
    let project = workspace("invalid_named_http_method");
    let home = workspace("invalid_named_http_method_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project \"invalid_named_http_method\"\nkind application\nentry \"src/main.zrk\"\npermissions {\nenvironment {\nread: { names: [\"APP_MODE\"]; during: runtime; }\n}\n}\n",
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        r#"import { HTTP, HTTPBody, HTTPClient, HTTPError, HTTPHeaders, HTTPResponse, URL } from std.http;
import { stdout } from std.io;
fn report(result: Result<HTTPResponse, HTTPError>): Void {
    match result {
        Ok(_) => stdout.println("invalid method accepted");
        Error(error) => match error {
            HTTPError.InvalidArgument => stdout.println("invalid argument");
            _ => stdout.println(error.to_string());
        }
    }
}
fn main(): Void {
    match URL.parse("http://127.0.0.1:1/") {
        Error(error) => stdout.println(error.to_string());
        Ok(url) => {
            mut headers: HTTPHeaders = HTTPHeaders.create();
            mut body: Array<Byte> = Array(0);
            mut empty_chunk: Array<Byte> = Array(0);
            report(HTTP.request_named("BAD METHOD", url, body, headers));
            report(HTTP.request_stream_named(
                "BAD METHOD", url, headers,
                (_index: UInt64): Array<Byte> => empty_chunk,
            ));
            match HTTPClient.create() {
                Error(error) => stdout.println(error.to_string());
                Ok(client) => {
                    report(client.request_named("BAD METHOD", url, body, headers));
                    mut captured_byte: Int32 = 65;
                    mut streaming_body = HTTPBody.Stream(
                        headers,
                        (_index: UInt64): Array<Byte> => {
                            mut stream_chunk: Array<Byte> = Array(1);
                            stream_chunk[0] = captured_byte as Byte;
                            return stream_chunk;
                        },
                    );
                    report(client.request_named_body("BAD METHOD", url, streaming_body));
                    match streaming_body {
                        HTTPBody.Stream(_, producer) => {
                            mut captured_result = producer(0 as UInt64);
                            stdout.println(captured_result[0] as Int32);
                        }
                        _ => stdout.println("wrong body variant");
                    }
                    _ = client.close();
                }
            }
        }
    }
}"#,
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run invalid-method fixture");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "invalid argument\ninvalid argument\ninvalid argument\ninvalid argument\n65\n"
    );
}

#[test]
fn checked_http_response_constructor_enforces_status_and_body_bounds() {
    let output = crate_of(
        "checked_http_response_constructor",
        &[(
            "main.zrk",
            "import { HTTPError, HTTPResponse } from std.http;\n\
             import { stdout } from std.io;\n\
             fn main(): Void {\n\
                 mut empty: Array<Byte> = Array(0);\n\
                 match HTTPResponse.try_from_bytes(200, empty) { Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }\n\
                 match HTTPResponse.try_from_bytes(99, empty) { Ok(_) => stdout.println(\"invalid low status accepted\"); Error(error) => stdout.println(error.to_string()); }\n\
                 match HTTPResponse.try_from_bytes(600, empty) { Ok(_) => stdout.println(\"invalid high status accepted\"); Error(error) => stdout.println(error.to_string()); }\n\
                 mut oversized: Array<Byte> = Array(16777217);\n\
                 match HTTPResponse.try_from_bytes(200, oversized) { Ok(_) => stdout.println(\"oversized response accepted\"); Error(error) => stdout.println(error.to_string()); }\n\
                 mut expected: HTTPError = HTTPError.InvalidStatus;\n\
                 _ = expected;\n\
             }",
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "200\nInvalidStatus\nInvalidStatus\nBodyTooLarge\n"
    );
}

#[test]
fn standard_http_response_text_and_json_constructors_set_content_type() {
    let output = crate_of(
        "http_response_text_json_constructors",
        &[(
            "main.zrk",
            r#"import { HTTPError, HTTPResponse } from std.http;
import { stdout } from std.io;
fn main(): Void {
    mut text = HTTPResponse.from_text(201, "hello");
    stdout.println(text.status_code());
    match text.bytes() { Ok(body) => stdout.println(body.length); Error(error) => stdout.println(error.to_string()); }
    match text.text() { Ok(_) => stdout.println("duplicate body read accepted"); Error(error) => match error { HTTPError.BodyConsumed => stdout.println("body consumed"); _ => stdout.println("unexpected body error"); } }
    mut text_only = HTTPResponse.from_text(203, "world");
    match text_only.text() { Ok(body) => stdout.println(body); Error(error) => stdout.println(error.to_string()); }
    match text_only.bytes() { Ok(_) => stdout.println("duplicate text read accepted"); Error(error) => match error { HTTPError.BodyConsumed => stdout.println("body consumed"); _ => stdout.println("unexpected body error"); } }
    match text.header_values("CONTENT-TYPE") { Ok(values) => stdout.println(values[0]); Error(_) => stdout.println("missing text content type"); }
    mut json = HTTPResponse.from_json_text(202, "true");
    stdout.println(json.status_code());
    match json.header_values("content-type") { Ok(values) => stdout.println(values[0]); Error(_) => stdout.println("missing json content type"); }
    match HTTPResponse.try_from_text(99, "bad") { Ok(_) => stdout.println("invalid text status accepted"); Error(error) => stdout.println(error.to_string()); }
    match HTTPResponse.try_from_json(200, "true") { Ok(response) => match response.header_values("content-type") { Ok(values) => stdout.println(values[0]); Error(_) => stdout.println("missing checked json type"); }; Error(error) => stdout.println(error.to_string()); }
}"#,
        )],
    );

    assert_eq!(
        output.status, 0,
        "status: {}\nstdout:\n{}\nstderr:\n{}",
        output.status, output.stdout, output.stderr
    );
    assert_eq!(
        normalize(&output.stdout),
        "201\n5\nbody consumed\nworld\nbody consumed\ntext/plain; charset=utf-8\n202\napplication/json\nInvalidStatus\napplication/json\n"
    );
}

#[test]
fn http_response_json_decoding_uses_a_static_type_contract() {
    let output = crate_of(
        "http_response_json_static_decoder",
        &[(
            "main.zrk",
            r#"import { HTTPError, HTTPJsonParsable, HTTPResponse, decode_json } from std.http;
import { stdout } from std.io;
class ResponseId implements HTTPJsonParsable<ResponseId> {
    value: Int32;
    construct(value: Int32) { this.value = value; }
    static parse_json(document: String): Result<ResponseId, String> {
        return match Int32.parse(document) {
            Ok(value) => Ok<ResponseId, String>(ResponseId(value));
            Error(_) => Error<ResponseId, String>("expected a JSON integer");
        };
    }
}
fn main(): Void {
    mut valid = HTTPResponse.from_json_text(200, "42");
    match decode_json<ResponseId>(valid) { Ok(value) => stdout.println(value.value); Error(error) => stdout.println(error.to_string()); }
    mut malformed = HTTPResponse.from_json_text(200, "not-json");
    match decode_json<ResponseId>(malformed) { Ok(_) => stdout.println("invalid JSON accepted"); Error(error) => stdout.println(error.to_string()); }
    mut invalid_text = HTTPResponse.from_bytes(200, [255 as Byte]);
    match decode_json<ResponseId>(invalid_text) { Ok(_) => stdout.println("invalid UTF-8 accepted"); Error(error) => stdout.println(error.to_string()); }
}"#,
        )],
    );

    assert_eq!(
        output.status, 0,
        "status: {}\nstdout:\n{}\nstderr:\n{}",
        output.status, output.stdout, output.stderr
    );
    assert_eq!(normalize(&output.stdout), "42\nInvalidJson\nInvalidText\n");
}

/// Each body is read once through the function and once through the method, and
/// both lines must match. A second read fails the same way in both forms.
#[test]
fn http_response_json_method_matches_decode_json() {
    let output = crate_of(
        "http_response_json_method",
        &[(
            "main.zrk",
            r#"import { HTTPError, HTTPJsonParsable, HTTPResponse, decode_json } from std.http;
import { stdout } from std.io;
class ResponseId implements HTTPJsonParsable<ResponseId> {
    value: Int32;
    construct(value: Int32) { this.value = value; }
    static parse_json(document: String): Result<ResponseId, String> {
        return match Int32.parse(document) {
            Ok(value) => Ok<ResponseId, String>(ResponseId(value));
            Error(_) => Error<ResponseId, String>("expected a JSON integer");
        };
    }
}
fn show(result: Result<ResponseId, HTTPError>): Void {
    match result {
        Ok(value) => { stdout.println(value.value); }
        Error(error) => { stdout.println(error.to_string()); }
    };
}
fn compare(function: HTTPResponse, method: HTTPResponse): Void {
    show(decode_json<ResponseId>(function));
    show(method.json<ResponseId>());
    show(decode_json<ResponseId>(function));
    show(method.json<ResponseId>());
}
fn main(): Void {
    compare(HTTPResponse.from_json_text(200, "42"), HTTPResponse.from_json_text(200, "42"));
    compare(HTTPResponse.from_json_text(200, "not-json"), HTTPResponse.from_json_text(200, "not-json"));
    compare(HTTPResponse.from_bytes(200, [255 as Byte]), HTTPResponse.from_bytes(200, [255 as Byte]));
}
main();"#,
        )],
    );

    assert_eq!(
        output.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(
        normalize(&output.stdout),
        "42\n42\nBodyConsumed\nBodyConsumed\n\
         InvalidJson\nInvalidJson\nBodyConsumed\nBodyConsumed\n\
         InvalidText\nInvalidText\nBodyConsumed\nBodyConsumed\n"
    );
}

#[test]
fn standard_http_headers_validate_and_preserve_repeated_values() {
    let output = crate_of(
        "http_headers_validated_collection",
        &[(
            "main.zrk",
            r#"import { HTTPHeaders } from std.http;
import { HTTPResponse } from std.http;
import { stdout } from std.io;
fn main(): Void {
    mut headers = HTTPHeaders.create();
    match headers.add("X-Tag", "one") { Ok(_) => stdout.println("added"); Error(error) => stdout.println(error.to_string()); }
    match headers.add("x-tag", "two") { Ok(_) => stdout.println("added"); Error(error) => stdout.println(error.to_string()); }
    stdout.println(headers.get("X-TAG") ?? "missing");
    mut values = headers.get_all("x-tag");
    stdout.println(values.length);
    stdout.println(values[0]);
    stdout.println(values[1]);
    match headers.set("X-Tag", "replacement") { Ok(_) => stdout.println("set"); Error(error) => stdout.println(error.to_string()); }
    values = headers.get_all("x-tag");
    stdout.println(values.length);
    stdout.println(values[0]);
    match headers.add("bad name", "value") { Ok(_) => stdout.println("invalid name accepted"); Error(error) => stdout.println(error.to_string()); }
    match headers.add("Content-Length", "0") { Ok(_) => stdout.println("framing header accepted"); Error(error) => stdout.println(error.to_string()); }
    match headers.add("safe", "line\nbreak") { Ok(_) => stdout.println("invalid value accepted"); Error(error) => stdout.println(error.to_string()); }
    mut body: Array<Byte> = [];
    match HTTPResponse.try_with_headers(201, body, headers) {
        Ok(response) => match response.header_values("x-tag") {
            Ok(response_values) => { stdout.println(response_values.length); stdout.println(response_values[0]); }
            Error(error) => stdout.println(error.to_string());
        };
        Error(error) => stdout.println(error.to_string());
    }
    match HTTPResponse.try_with_headers(99, body, headers) { Ok(_) => stdout.println("invalid status accepted"); Error(error) => stdout.println(error.to_string()); }
}"#,
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "added\nadded\none\n2\none\ntwo\nset\n1\nreplacement\nInvalidName\nForbiddenName\nInvalidValue\n1\nreplacement\nInvalidStatus\n"
    );
}

#[test]
fn standard_http_headers_enforce_the_field_count_bound() {
    let names = (0..256)
        .map(|index| format!("\"x-{index}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let mut source = format!(
        "import {{ HTTPHeaders }} from std.http;\nimport {{ stdout }} from std.io;\nfn main(): Void {{\nmut headers = HTTPHeaders.create();\nmut names: Array<String> = [{names}];\nmut index: UInt64 = 0;\nwhile index < names.length {{ _ = headers.add(names[index], \"v\"); index += 1; }}\n"
    );
    source.push_str(
        "match headers.add(\"x-overflow\", \"v\") { Ok(_) => stdout.println(\"overflow accepted\"); Error(error) => stdout.println(error.to_string()); }\nmatch headers.set(\"x-0\", \"replaced\") { Ok(_) => stdout.println(\"replacement accepted\"); Error(error) => stdout.println(error.to_string()); }\nmatch headers.set(\"x-new\", \"v\") { Ok(_) => stdout.println(\"new field accepted\"); Error(error) => stdout.println(error.to_string()); }\n}\n",
    );
    let output = crate_of("http_headers_field_count_limit", &[("main.zrk", &source)]);

    assert_eq!(
        output.status, 0,
        "status: {}\nstdout:\n{}\nstderr:\n{}",
        output.status, output.stdout, output.stderr
    );
    assert_eq!(
        normalize(&output.stdout),
        "TooManyFields\nreplacement accepted\nTooManyFields\n"
    );
}

#[test]
fn standard_http_headers_enforce_the_byte_limit_and_recalculate_set_size() {
    let value = "v".repeat(65_535);
    let source = format!(
        r#"import {{ HTTPHeaders }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    mut headers = HTTPHeaders.create();
    match headers.add("x", "{value}") {{ Ok(_) => stdout.println("boundary accepted"); Error(error) => stdout.println(error.to_string()); }}
    match headers.add("z", "v") {{ Ok(_) => stdout.println("overflow accepted"); Error(error) => stdout.println(error.to_string()); }}
    match headers.set("x", "small") {{ Ok(_) => stdout.println("space restored"); Error(error) => stdout.println(error.to_string()); }}
    match headers.add("z", "v") {{ Ok(_) => stdout.println("added after set"); Error(error) => stdout.println(error.to_string()); }}
}}"#
    );
    let output = crate_of("http_headers_byte_limit", &[("main.zrk", &source)]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "boundary accepted\nHeadersTooLarge\nspace restored\nadded after set\n"
    );
}

#[test]
fn standard_http_url_resolves_rfc_references_without_network_access() {
    let output = crate_of(
        "standard_http_url_resolve_native",
        &[(
            "main.zrk",
            "import { URL } from std.http;\n\
             import { stdout } from std.io;\n\
             fn main(): Void {\n\
                 match URL.parse(\"https://example.com/a/b\") {\n\
                     Ok(base) => match URL.resolve(base, \"../items?q=two\") {\n\
                         Ok(url) => stdout.println(url.as_string());\n\
                         Error(_) => stdout.println(\"resolution failed\");\n\
                     };\n\
                     Error(_) => stdout.println(\"base failed\");\n\
                 };\n\
             }",
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "https://example.com/items?q=two\n"
    );
}

#[test]
fn environment_api_is_bundled_and_fails_closed_without_runtime_approval() {
    let output = crate_of(
        "standard_environment_fail_closed",
        &[(
            "main.zrk",
            "import { Env, SecretString } from std.environment;\n\
             import { stdout } from std.io;\n\
             \n\
                 match Env.get(\"ZIRK_TEST_VALUE\") {\n\
                     Ok(_) => stdout.println(\"unexpected\");\n\
                     Error(_) => stdout.println(\"denied\");\n\
                 }\n\
                 match Env.get(\"ZIRK_TEST_VALUE\") {\n\
                     Ok(_) => stdout.println(\"unexpected fallback\");\n\
                     Error(_) => stdout.println(\"fallback denied\");\n\
                 }\n\
                 match Env.get(\"ZIRK_TEST_VALUE\") {\n\
                     Ok(_) => stdout.println(\"unexpected null fallback\");\n\
                     Error(_) => stdout.println(\"null fallback denied\");\n\
                 }\n\
                 stdout.println(Env.get(\"ZIRK_TEST_VALUE\"));\n\
                 stdout.println(Env.get(\"ZIRK_TEST_VALUE\") ?? \"fallback\");\n\
                 match Env.require(\"ZIRK_TEST_VALUE\") {\n\
                     Ok(_) => stdout.println(\"unexpected required value\");\n\
                     Error(_) => stdout.println(\"require denied\");\n\
                 }\n\
                 match Env.contains(\"ZIRK_TEST_VALUE\") {\n\
                     Ok(_) => stdout.println(\"unexpected containment\");\n\
                     Error(_) => stdout.println(\"containment denied\");\n\
                 }\n\
                 match Env.list_names() {\n\
                     Ok(_) => stdout.println(\"unexpected listing\");\n\
                     Error(_) => stdout.println(\"listing denied\");\n\
                 }\n\
                 match Env.get_secret(\"ZIRK_TEST_SECRET\") {\n\
                     Ok(_) => stdout.println(\"unexpected secret\");\n\
                     Error(_) => stdout.println(\"secret denied\");\n\
                 }\n\
                 stdout.println(SecretString(\"do-not-print\").to_string());\n                 mut secret_list: List<SecretString> = List(); secret_list.add(SecretString(\"do-not-print\")); stdout.println(secret_list);\n                 mut secret_map: Map<Int32, SecretString> = Map(); secret_map.set(1, SecretString(\"do-not-print\")); stdout.println(secret_map);\n\
                 stdout.println(SecretString(\"do-not-print\"));\n\
                 stdout.println(\"secret={SecretString(\"do-not-print\")}\");",
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "denied\nfallback denied\nnull fallback denied\n<Null>\nfallback\nrequire denied\ncontainment denied\nlisting denied\nsecret denied\n<redacted>\n[<redacted>]\n{1: <redacted>}\n<redacted>\nsecret=<redacted>\n"
    );
}

#[test]
fn capability_requirements_are_not_consent_and_denial_stays_local() {
    let project = workspace("capability_requirement_without_consent");
    let home = workspace("capability_requirement_without_consent_home");
    let toolchain_path = std::env::var_os("PATH").expect("test toolchain PATH");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let manifest = "project { name: \"approval.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nsource \"src\";\nrequires { environment.read; }\n";
    std::fs::write(project.join(".zkinit"), manifest).unwrap();
    write_entry(project.join("src/main.zrk"),
        "import { Env } from std.environment;\nimport { stdout } from std.io;\nmatch Env.get(\"APPROVAL_FIXTURE_VALUE\") { Ok(value) => stdout.println(value); Error(_) => stdout.println(\"denied\"); }\nmatch Env.get(\"APPROVAL_FIXTURE_VALUE\") { Ok(value) => stdout.println(value); Error(_) => stdout.println(\"denied again\"); }\nstdout.println(\"continued\");\n",
    )
    .unwrap();

    let inspection = TestCommand::new(compiler())
        .args(["permissions", "inspect", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("inspect the capability tree");
    assert!(inspection.status.success());
    let inspection = String::from_utf8_lossy(&inspection.stdout);
    assert!(inspection.contains("Direct requires:\n  environment.read"));
    assert!(inspection.contains(
        "`requires` declares possible operations; saved consent contains exact resources."
    ));

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env_clear()
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("PATH", &toolchain_path)
        .env("APPROVAL_FIXTURE_VALUE", "must-not-be-read")
        .output()
        .expect("run without an interactive terminal or saved consent");
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "denied\ndenied again\ncontinued\n"
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("attempted but denied environment.read for APPROVAL_FIXTURE_VALUE"),
        "missing denied-operation warning: {stderr}"
    );
    assert!(
        stderr.contains("(requested by approval.fixture (application))"),
        "requester should be the active application call site: {stderr}"
    );
    assert_eq!(
        stderr
            .matches("attempted but denied environment.read")
            .count(),
        1
    );
    assert!(!stderr.contains("must-not-be-read"));
    assert_eq!(
        std::fs::read_to_string(project.join(".zkinit")).unwrap(),
        manifest
    );
    assert!(!approval_security_directory(&home).exists());

    let blanket = TestCommand::new(compiler())
        .args(["permissions", "approve", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("reject the removed blanket approval command");
    assert!(!blanket.status.success());
    assert!(
        String::from_utf8_lossy(&blanket.stderr)
            .contains("blanket permission approval was removed")
    );
}

#[test]
fn protected_operation_prompt_uses_the_active_dependency_identity_and_path() {
    let project = workspace("permission_dependency_requester");
    let home = workspace("permission_dependency_requester_home");
    let toolchain_path = std::env::var_os("PATH").expect("test toolchain PATH");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(project.join("vendor/permissions/src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"permission.consumer\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.permissions: { from: \"path:vendor/permissions\"; version: \"^1.0\"; } }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        "import { read_secret } from acme.permissions;\nread_secret();\n",
    )
    .unwrap();
    std::fs::write(
        project.join("vendor/permissions/.zkinit"),
        "project { name: \"acme.permissions\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\nrequires { environment.read; }\n",
    )
    .unwrap();
    std::fs::write(
        project.join("vendor/permissions/src/package.zrk"),
        "package acme.permissions;\nimport { Env } from std.environment;\nshare fn read_secret(): Void { mut value = Env.get(\"DEPENDENCY_ONLY_VALUE\"); _ = value; }\n",
    )
    .unwrap();

    let install = TestCommand::new(compiler())
        .arg("install")
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("lock local permission dependency");
    assert!(
        install.status.success(),
        "{}{}",
        String::from_utf8_lossy(&install.stdout),
        String::from_utf8_lossy(&install.stderr)
    );

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env_clear()
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("PATH", &toolchain_path)
        .env("DEPENDENCY_ONLY_VALUE", "must-not-be-read")
        .output()
        .expect("run without consent to the dependency operation");
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("requested by acme.permissions 1.0.0 [sha256:")
            && stderr.contains("via permission.consumer -> acme.permissions"),
        "dependency identity and active dependency path are missing: {stderr}"
    );
    assert!(!stderr.contains("requested by permission.consumer (application)"));
    assert!(!stderr.contains("must-not-be-read"));
    assert!(
        !std::fs::read_to_string(project.join(".zkinit"))
            .unwrap()
            .contains("requires { environment.read; }")
    );
    assert!(!approval_security_directory(&home).exists());
}

#[test]
fn a_dependency_stack_overflow_leaves_the_application_as_requester() {
    let project = workspace("permission_requester_after_overflow");
    let home = workspace("permission_requester_after_overflow_home");
    let toolchain_path = std::env::var_os("PATH").expect("test toolchain PATH");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(project.join("vendor/deep/src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"permission.consumer\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.deep: { from: \"path:vendor/deep\"; version: \"^1.0\"; } }\nrequires { environment.read; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        "import { dive } from acme.deep;\nimport { Env } from std.environment;\nimport { stdout } from std.io;\ntry { _ = dive(0); } catch StackOverflowError(_) { stdout.println(\"overflow caught\"); }\nmut value = Env.get(\"APPLICATION_VALUE\");\n_ = value;\n",
    )
    .unwrap();
    std::fs::write(
        project.join("vendor/deep/.zkinit"),
        "project { name: \"acme.deep\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n",
    )
    .unwrap();
    std::fs::write(
        project.join("vendor/deep/src/package.zrk"),
        "package acme.deep;\nshare fn dive(depth: Int32): Int32 { return dive(depth + 1) + 1; }\n",
    )
    .unwrap();

    let install = TestCommand::new(compiler())
        .arg("install")
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("lock local dependency");
    assert!(
        install.status.success(),
        "{}{}",
        String::from_utf8_lossy(&install.stdout),
        String::from_utf8_lossy(&install.stderr)
    );

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env_clear()
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("PATH", &toolchain_path)
        .output()
        .expect("run without consent");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{stdout}{stderr}");
    assert!(stdout.contains("overflow caught"), "{stdout}{stderr}");
    assert!(
        stderr.contains("requested by permission.consumer (application)")
            && !stderr.contains("requested by acme.deep"),
        "the application's operation is not attributed to it: {stderr}"
    );
}

#[test]
fn compiled_secret_http_sink_rejects_plaintext_before_connecting() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let origin = format!("http://127.0.0.1:{port}");
    let project = workspace("secret_http_sink_plaintext_rejected");
    let home = workspace("secret_http_sink_plaintext_rejected_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"secret.http.sink.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nenvironment {{\nsecrets: {{ names: [\"SINK_TEST_SECRET\"]; during: runtime; }}\n}}\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    let source = r#"import { Env } from std.environment;
import { HTTP, HTTPHeaders, HTTPMethod, URL } from std.http;
import { stdout } from std.io;
    match Env.get_secret("SINK_TEST_SECRET") {
        Error(_) => stdout.println("secret denied");
        Ok(secret) => match URL.parse("ORIGIN/") {
            Error(_) => stdout.println("URL rejected");
            Ok(url) => {
                mut body: Array<Byte> = [];
                mut headers: HTTPHeaders = HTTPHeaders.create();
                match HTTP.request_with_secret_header(HTTPMethod.Get, url, body, headers, "Authorization", secret) {
                    Error(_) => stdout.println("sink rejected");
                    Ok(_) => stdout.println("unexpected plaintext sink success");
                }
            }
        }
    }
"#
        .replace("ORIGIN", &origin);
    write_entry(project.join("src/main.zrk"), source).unwrap();

    seed_exact_test_consent(&project, &home);

    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("SINK_TEST_SECRET", "never-send-this-in-plaintext")
        .output()
        .expect("run compiled secret sink fixture");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "sink rejected\n"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("never-send-this-in-plaintext"));
    assert!(
        matches!(listener.accept(), Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
}

#[test]
fn bundled_std_http_get_and_head_return_managed_responses_under_an_exact_grant() {
    use std::io::{BufRead, BufReader, Read};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let large_http_body = vec![0; 128 * 1024];
    let server = std::thread::spawn(move || {
        let requests = [
            ("GET", &b"pong"[..]),
            ("GET", &[0xff][..]),
            ("HEAD", &b""[..]),
            ("GET", &b"hello"[..]),
            ("GET", &b"world"[..]),
            ("GET", &b"good"[..]),
            ("GET", &large_http_body[..]),
            ("GET", &large_http_body[..]),
        ];
        for (request_index, (method, response_body)) in requests.into_iter().enumerate() {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            assert_eq!(request_line, format!("{method} / HTTP/1.1\r\n"));
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
            }
            let mut stream = reader.into_inner();
            let headers = format!(
                "HTTP/1.1 200 OK\r\nSet-Cookie: first=1\r\nContent-Type: text/plain\r\nSet-Cookie: second=2\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response_body.len()
            );
            let response_write = stream
                .write_all(headers.as_bytes())
                .and_then(|()| stream.write_all(response_body));
            // The last two requests intentionally close streams early, so a
            // peer reset while writing their remaining bodies is expected.
            if request_index < 6 {
                response_write.unwrap();
            }
            if request_index >= 4 {
                let mut probe = [0; 1];
                assert!(matches!(stream.read(&mut probe), Ok(0) | Err(_)));
            }
        }
    });

    let project = workspace("approved_std_http_get");
    let home = workspace("approved_std_http_get_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.get.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ HTTP, HTTPError, HTTPStreamChunk, HTTPStreamResponse, URL }} from std.http;\n\
             import {{ stdout }} from std.io;\n\
             fn consume_stream(stream: HTTPStreamResponse): Void {{\n\
                 stdout.println(stream.status_code());\n\
                 match stream.header_values(\"set-cookie\") {{ Ok(values) => {{ stdout.println(values.length); stdout.println(values[0]); stdout.println(values[1]); }} Error(_) => stdout.println(\"stream header lookup failed\"); }}\n\
                 match stream.read_chunk(0) {{ HTTPStreamChunk.Error(error) => match error {{ HTTPError.InvalidArgument => stdout.println(\"invalid chunk size\"); _ => stdout.println(\"wrong chunk error\"); }} _ => stdout.println(\"invalid chunk size accepted\"); }}\n\
                 match stream.read_chunk(65537) {{ HTTPStreamChunk.Error(error) => match error {{ HTTPError.InvalidArgument => stdout.println(\"invalid chunk size\"); _ => stdout.println(\"wrong chunk error\"); }} _ => stdout.println(\"oversized chunk size accepted\"); }}\n\
                 match stream.read_chunk(2) {{ HTTPStreamChunk.Bytes(part) => {{ stdout.println(part[0]); stdout.println(part[1]); }} HTTPStreamChunk.End => stdout.println(\"early eof\"); HTTPStreamChunk.Error(_) => stdout.println(\"stream read failed\"); }}\n\
                 match stream.read_chunk(2) {{ HTTPStreamChunk.Bytes(part) => {{ stdout.println(part[0]); stdout.println(part[1]); }} HTTPStreamChunk.End => stdout.println(\"early eof\"); HTTPStreamChunk.Error(_) => stdout.println(\"stream read failed\"); }}\n\
                 match stream.read_chunk(2) {{ HTTPStreamChunk.Bytes(part) => stdout.println(part[0]); HTTPStreamChunk.End => stdout.println(\"early eof\"); HTTPStreamChunk.Error(_) => stdout.println(\"stream read failed\"); }}\n\
                 match stream.read_chunk(2) {{ HTTPStreamChunk.Bytes(_) => stdout.println(\"extra stream bytes\"); HTTPStreamChunk.End => stdout.println(\"stream eof\"); HTTPStreamChunk.Error(_) => stdout.println(\"stream read failed\"); }}\n\
                 stream.close();\n\
             }}\n\
             fn close_stream_early(url: URL): Void {{\n\
                 match HTTP.get_stream(url) {{\n\
                     Ok(stream) => stdout.println(stream.close());\n\
                     Error(_) => stdout.println(\"early close request failed\");\n\
                 }}\n\
             }}\n\
             fn abandon_stream(url: URL): Void {{\n\
                 match HTTP.get_stream(url) {{\n\
                     Ok(stream) => stdout.println(stream.status_code());\n\
                     Error(_) => stdout.println(\"abandoned stream open failed\");\n\
                 }}\n\
             }}\n\
             fn consume_stream_bytes(url: URL): Void {{\n\
                 match HTTP.get_stream(url) {{\n\
                     Ok(response) => {{\n\
                         match response.bytes() {{ Ok(body) => {{ stdout.println(body.length); stdout.println(body[0]); }} Error(_) => stdout.println(\"stream bytes failed\"); }}\n\
                         match response.bytes() {{ Error(error) => match error {{ HTTPError.BodyConsumed => stdout.println(\"body consumed\"); _ => stdout.println(\"other stream body error\"); }} Ok(_) => stdout.println(\"duplicate stream body read\"); }}\n\
                     }}\n\
                     Error(_) => stdout.println(\"stream bytes request failed\");\n\
                 }}\n\
             }}\n\
             fn consume_stream_text(url: URL): Void {{\n\
                 match HTTP.get_stream(url) {{\n\
                     Ok(response) => match response.text() {{ Ok(value) => stdout.println(value); Error(_) => stdout.println(\"stream text failed\"); }}\n\
                     Error(_) => stdout.println(\"stream text request failed\");\n\
                 }}\n\
             }}\n\
             fn main(): Void {{\n\
                 match URL.parse(\"HTTP://127.0.0.1:{}\") {{\n\
                     Ok(url) => {{\n\
                         stdout.println(url.as_string());\n\
                         match HTTP.get(url) {{\n\
                         Ok(response) => {{\n\
                             stdout.println(response.status_code());\n\
                             match response.bytes() {{ Ok(body) => {{ stdout.println(body.length); stdout.println(body[0]); }} Error(_) => stdout.println(\"body read failed\"); }}\n\
                             match response.bytes() {{ Ok(_) => stdout.println(\"duplicate body read accepted\"); Error(error) => match error {{ HTTPError.BodyConsumed => stdout.println(\"body consumed\"); _ => stdout.println(\"other body error\"); }} }}\n\
                             match response.header_values(\"set-cookie\") {{\n\
                                 Ok(values) => {{\n\
                                     stdout.println(values.length);\n\
                                     stdout.println(values[0]);\n\
                                     stdout.println(values[1]);\n\
                                 }}\n\
                                 Error(_) => stdout.println(\"header lookup failed\");\n\
                             }}\n\
                             match response.text() {{\n\
                                 Ok(_) => stdout.println(\"duplicate body text accepted\");\n\
                                 Error(error) => match error {{ HTTPError.BodyConsumed => stdout.println(\"body consumed\"); _ => stdout.println(\"other text error\"); }}\n\
                             }}\n\
                             match HTTP.get(url) {{\n\
                                 Ok(invalid_response) => match invalid_response.text() {{\n\
                                     Ok(_) => stdout.println(\"malformed UTF-8 accepted\");\n\
                                     Error(error) => match error {{\n\
                                         HTTPError.InvalidText => stdout.println(\"invalid text\");\n\
                                         _ => stdout.println(\"other text error\");\n\
                                     }}\n\
                                 }}\n\
                                 Error(_) => stdout.println(\"second request failed\");\n\
                             }}\n\
                             match HTTP.head(url) {{\n\
                                 Ok(head_response) => {{\n\
                                     stdout.println(head_response.status_code());\n\
                                     match head_response.bytes() {{ Ok(body) => stdout.println(body.length); Error(_) => stdout.println(\"HEAD body read failed\"); }}\n\
                                 }}\n\
                                 Error(_) => stdout.println(\"HEAD request failed\");\n\
                             }}\n\
                             match HTTP.get_stream(url) {{\n\
                                 Ok(stream) => consume_stream(stream);\n\
                                 Error(_) => stdout.println(\"stream request failed\");\n\
                                 }}\n\
                             consume_stream_bytes(url);\n\
                             consume_stream_text(url);\n\
                             close_stream_early(url);\n\
                             abandon_stream(url);\n\
                         }}\n\
                         Error(_) => stdout.println(\"request failed\");\n\
                         }}\n\
                     }}\n\
                     Error(_) => stdout.println(\"invalid URL\");\n\
                 }}\n\
             }}",
            address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved std.http GET program");
    eprintln!(
        "run status={} stdout={} stderr={}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(run.status.success());
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        format!(
            "http://127.0.0.1:{}/\n200\n4\n112\nbody consumed\n2\nfirst=1\nsecond=2\nbody consumed\ninvalid text\n200\n0\n200\n2\nfirst=1\nsecond=2\ninvalid chunk size\ninvalid chunk size\n104\n101\n108\n108\n111\nstream eof\n5\n119\nbody consumed\ngood\ntrue\n200\n",
            address.port()
        )
    );
    server.join().unwrap();
}

#[test]
fn bundled_std_http_websocket_server_dispatches_approved_owner_task_session() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = probe.local_addr().unwrap();
    drop(probe);
    let peer = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async move {
            let endpoint = format!("ws://{address}/socket");
            let mut malformed_stream = None;
            for _ in 0..LOOPBACK_CONNECT_ATTEMPTS {
                match tokio::net::TcpStream::connect(address).await {
                    Ok(connected) => { malformed_stream = Some(connected); break; }
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
                }
            }
            let mut malformed_stream = malformed_stream.expect("Zirk WebSocket server should start within one minute");
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            malformed_stream.write_all(b"GET /socket HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").await.unwrap();
            let mut malformed_response = Vec::new();
            malformed_stream.read_to_end(&mut malformed_response).await.unwrap();
            assert!(malformed_response.starts_with(b"HTTP/1.1 400"), "{malformed_response:?}");

            let denied_stream = tokio::net::TcpStream::connect(address).await.unwrap();
            let mut denied = endpoint.as_str().into_client_request().unwrap();
            denied.headers_mut().insert("origin", "https://evil.example".parse().unwrap());
            assert!(matches!(tokio_tungstenite::client_async(denied, denied_stream).await,
                Err(tokio_tungstenite::tungstenite::Error::Http(response)) if response.status() == http::StatusCode::FORBIDDEN));

            let stream = tokio::net::TcpStream::connect(address).await.unwrap();
            let mut request = endpoint.as_str().into_client_request().unwrap();
            request.headers_mut().insert("origin", "https://app.example".parse().unwrap());
            request.headers_mut().insert("sec-websocket-protocol", "zirk.v1, zirk.v2".parse().unwrap());
            let (mut websocket, response) = tokio_tungstenite::client_async(request, stream).await.unwrap();
            assert_eq!(response.headers().get("sec-websocket-protocol").unwrap(), "zirk.v2");
            websocket.send(Message::Text("hello".into())).await.unwrap();
            assert!(matches!(websocket.next().await.unwrap().unwrap(), Message::Text(text) if text == "echo:hello"));
            websocket.close(None).await.unwrap();
            assert!(matches!(websocket.next().await.unwrap().unwrap(), Message::Close(_)));

            let stream = tokio::net::TcpStream::connect(address).await.unwrap();
            let mut request = endpoint.as_str().into_client_request().unwrap();
            request.headers_mut().insert("origin", "https://app.example".parse().unwrap());
            let (mut websocket, _) = tokio_tungstenite::client_async(request, stream).await.unwrap();
            let _ = websocket.send(Message::Binary(vec![0; 16 * 1024 * 1024 + 1].into())).await;
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), websocket.next()).await;
        });
    });

    let project = workspace("approved_std_http_websocket_server");
    let home = workspace("approved_std_http_websocket_server_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(project.join(".zkinit"), format!(
        "project \"std.http.websocket.server.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n", address.port()
    )).unwrap();
    write_entry(project.join("src/main.zrk"), format!(r#"
import {{ HTTPError, HTTPServer, HTTPWebSocket, HTTPWebSocketMessage }} from std.http;
import {{ TCPListener }} from std.net::tcp;
import {{ stdout }} from std.io;
fn echo(socket: HTTPWebSocket, value: String): Void {{
    _ = socket.send(HTTPWebSocketMessage.Text("echo:" + value));
}}
fn ignore(): Void {{ return; }}
fn report(error: HTTPError): Void {{ stdout.println(error.to_string()); }}
fn process(socket: HTTPWebSocket, message: HTTPWebSocketMessage): Void {{
    match message {{
        HTTPWebSocketMessage.Text(value) => echo(socket, value);
        _ => ignore();
    }};
}}
fn handle(socket: HTTPWebSocket): Void {{
    match socket.receive() {{
        Ok(message) => process(socket, message);
        Error(error) => report(error);
    }}
}}
fn main(): Void {{
    match TCPListener.bind("tcp://127.0.0.1:{0}") {{
        Ok(listener) => {{
            mut origins: List<String> = List(); origins.add("https://app.example");
            mut protocols: List<String> = List(); protocols.add("zirk.v2"); protocols.add("zirk.v1");
            mut count: Int32 = 0;
            while count < 4 {{
                match listener.accept() {{
                    Ok(stream) => match HTTPServer.serve_websocket_once(stream, "/socket", origins, protocols, 8, handle) {{
                        Ok(_) => stdout.println("served"); Error(error) => stdout.println("server-error:" + error.to_string());
                    }};
                    Error(_) => stdout.println("accept-error");
                }}
                count += 1;
            }}
            _ = listener.close();
        }}
        Error(_) => stdout.println("listen-error");
    }}
}}
"#, address.port())).unwrap();
    seed_exact_test_consent(&project, &home);
    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let output = normalize(&String::from_utf8_lossy(&run.stdout));
    assert!(output.starts_with("served\nserved\nserved\n"), "{output}");
    assert!(output.contains("BodyTooLarge"), "{output}");
    peer.join().unwrap();
}

#[test]
fn bundled_std_http_tls_websocket_server_dispatches_approved_owner_task_session() {
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);
    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let byte_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let source = format!(
        r#"
import {{ HTTPError, HTTPServer, HTTPWebSocket, HTTPWebSocketMessage }} from std.http;
import {{ TLSListener }} from std.net::tls;
import {{ stdout }} from std.io;
fn echo(socket: HTTPWebSocket, value: String): Void {{
    _ = socket.send(HTTPWebSocketMessage.Text("tls:" + value));
}}
fn ignore(): Void {{ return; }}
fn process(socket: HTTPWebSocket, message: HTTPWebSocketMessage): Void {{
    match message {{ HTTPWebSocketMessage.Text(value) => echo(socket, value); _ => ignore(); }};
}}
fn handle(socket: HTTPWebSocket): Void {{
    match socket.receive() {{ Ok(message) => process(socket, message); Error(_) => ignore(); }}
    match socket.receive() {{ Ok(message) => process(socket, message); Error(_) => ignore(); }}
}}
fn main(): Void {{
    mut cert: Array<Byte> = [{certificate}];
    mut key: Array<Byte> = [{private_key}];
    mut chain: Array<Array<Byte>> = [cert];
    mut origins: List<String> = List(); origins.add("https://app.example");
    mut protocols: List<String> = List();
    match HTTPServer.bind_tls("tcp://127.0.0.1:{port}", chain, key) {{
        Error(error) => stdout.println(error.to_string());
        Ok(listener) => match listener.accept() {{
            Error(_) => stdout.println("accept failed");
            Ok(stream) => match HTTPServer.serve_tls_websocket_once(stream, "/socket", origins, protocols, 1, handle) {{
                Ok(_) => stdout.println("served");
                Error(error) => stdout.println("server-error:" + error.to_string());
            }};
        }};
    }}
}}
"#,
        certificate = byte_literal(certificate),
        private_key = byte_literal(private_key)
    );

    let project = workspace("approved_std_http_tls_websocket_server");
    let home = workspace("approved_std_http_tls_websocket_server_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(project.join(".zkinit"), format!(
        "project \"std.http.tls.websocket.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"127.0.0.1:{port}\"]; during: runtime; }}\n}}\n}}\n"
    )).unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();

    seed_exact_test_consent(&project, &home);

    let mut child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let client = std::thread::spawn(move || -> Result<(), String> {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let socket = loop {
            match std::net::TcpStream::connect(("127.0.0.1", port)) {
                Ok(socket) => break socket,
                Err(error) if std::time::Instant::now() < deadline => {
                    let _ = error;
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => return Err(format!("TLS WebSocket connect failed: {error}")),
            }
        };
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
        let mut roots = tokio_rustls::rustls::RootCertStore::empty();
        roots
            .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
                root.to_vec(),
            ))
            .map_err(|error| error.to_string())?;
        let mut config = tokio_rustls::rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let config = std::sync::Arc::new(config);
        let name = tokio_rustls::rustls::pki_types::ServerName::try_from("localhost".to_owned())
            .map_err(|error| error.to_string())?;
        let connection = tokio_rustls::rustls::ClientConnection::new(config, name)
            .map_err(|error| error.to_string())?;
        let tls = tokio_rustls::rustls::StreamOwned::new(connection, socket);
        let request = format!("wss://localhost:{port}/socket")
            .into_client_request()
            .map_err(|error| error.to_string())?;
        let mut request = request;
        request
            .headers_mut()
            .insert("origin", "https://app.example".parse().unwrap());
        let (mut websocket, _) = tokio_tungstenite::tungstenite::client(request, tls)
            .map_err(|error| error.to_string())?;
        websocket
            .send(Message::Text("hello".into()))
            .map_err(|error| error.to_string())?;
        if !matches!(websocket.read().map_err(|error| error.to_string())?, Message::Text(text) if text == "tls:hello")
        {
            return Err("TLS WebSocket callback returned an unexpected echo".into());
        }
        websocket
            .send(Message::Close(None))
            .map_err(|error| error.to_string())?;
        match websocket.read().map_err(|error| error.to_string())? {
            Message::Close(Some(frame))
                if u16::from(frame.code) == 1001 && frame.reason == "message limit reached" => {}
            message => return Err(format!("unexpected bounded-session close: {message:?}")),
        }
        websocket.flush().map_err(|error| error.to_string())?;
        Ok(())
    });
    let result = client.join().expect("TLS WebSocket peer should not panic");
    if let Err(error) = result {
        end_program(&mut child);
        let output = child.wait_with_output().unwrap();
        panic!(
            "{error}; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "served\n",
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[allow(clippy::result_large_err)]
fn bundled_std_http_websocket_client_exchanges_typed_messages_with_approved_origin() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                let (socket, _) = listener.accept().await.unwrap();
                let mut websocket = tokio_tungstenite::accept_hdr_async(
                    socket,
                    |request: &http::Request<()>, mut response: http::Response<()>| {
                        assert_eq!(request.headers().get("origin").unwrap(), "https://app.example");
                        assert_eq!(request.headers().get("sec-websocket-protocol").unwrap(), "zirk.echo.v1");
                        response.headers_mut().insert("sec-websocket-protocol", "zirk.echo.v1".parse().unwrap());
                        Ok(response)
                    },
                ).await.unwrap();
                assert!(matches!(websocket.next().await.unwrap().unwrap(), Message::Text(text) if text == "client-text"));
                websocket.send(Message::Text("server-text".into())).await.unwrap();
                websocket.send(Message::Binary(vec![7, 8].into())).await.unwrap();
                websocket.send(Message::Ping(vec![1, 2, 3, 4, 5].into())).await.unwrap();
                assert!(matches!(websocket.next().await.unwrap().unwrap(), Message::Pong(bytes) if bytes.as_ref() == [1, 2, 3, 4, 5]));
                assert!(matches!(websocket.next().await.unwrap().unwrap(), Message::Binary(bytes) if bytes.as_ref() == [9, 10]));
                assert!(matches!(
                    websocket.next().await.unwrap().unwrap(),
                    Message::Close(Some(frame))
                        if frame.code == tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Normal
                            && frame.reason == "done"
                ));
                websocket.flush().await.unwrap();
            });
    });

    let project = workspace("approved_std_http_websocket_client");
    let home = workspace("approved_std_http_websocket_client_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.websocket.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
        r#"import {{ HTTPError, HTTPWebSocket, HTTPWebSocketMessage, URL }} from std.http;
import {{ stdout }} from std.io;
fn show_message(message: HTTPWebSocketMessage): Void {{
    match message {{
        HTTPWebSocketMessage.Text(value) => stdout.println("text:" + value);
        HTTPWebSocketMessage.Binary(bytes) => stdout.println("binary:" + bytes.length.to_string());
        HTTPWebSocketMessage.Ping(bytes) => stdout.println("ping:" + bytes.length.to_string());
        HTTPWebSocketMessage.Pong(bytes) => stdout.println("pong:" + bytes.length.to_string());
        _ => stdout.println("unexpected message");
    }}
}}
fn show_result(result: Result<HTTPWebSocketMessage, HTTPError>): Void {{
    match result {{ Ok(message) => show_message(message); Error(_) => stdout.println("receive failed"); }}
}}
fn send_text(socket: HTTPWebSocket): Void {{
    match socket.send(HTTPWebSocketMessage.Text("client-text")) {{ Ok(_) => stdout.println("sent text"); Error(_) => stdout.println("send text failed"); }}
}}
fn reject_oversized_message(socket: HTTPWebSocket): Void {{
    mut bytes: Array<Byte> = Array(16777217);
    match socket.send(HTTPWebSocketMessage.Binary(bytes)) {{
        Error(error) => stdout.println(error.to_string());
        _ => stdout.println("oversized accepted");
    }}
}}
fn send_binary(socket: HTTPWebSocket): Void {{
    mut bytes: Array<Byte> = Array(2);
    bytes[0] = 9 as Byte; bytes[1] = 10 as Byte;
    match socket.send(HTTPWebSocketMessage.Binary(bytes)) {{ Ok(_) => stdout.println("sent binary"); Error(_) => stdout.println("send binary failed"); }}
}}
fn exercise(url: URL): Void {{
    mut protocols: List<String> = List();
    protocols.add("zirk.echo.v1");
    match HTTPWebSocket.connect_with_options(url, "HTTPS://App.Example:443", protocols) {{
        Ok(socket) => {{
            reject_oversized_message(socket);
            send_text(socket);
            show_result(socket.receive());
            show_result(socket.receive());
            show_result(socket.receive());
            send_binary(socket);
            match socket.close_with(1000 as UInt16, "done") {{ Ok(_) => stdout.println("closed"); Error(_) => stdout.println("close failed"); }};
        }}
        Error(error) => match error {{
            HTTPError.InvalidUrl => stdout.println("connect invalid url");
            HTTPError.PermissionDenied => stdout.println("connect permission denied");
            HTTPError.Transport => stdout.println("connect transport");
            HTTPError.Protocol => stdout.println("connect protocol");
            HTTPError.Timeout => stdout.println("connect timeout");
            _ => stdout.println("connect other");
        }}
    }};
}}
fn main(): Void {{
    match URL.parse("http://127.0.0.1:{}/socket") {{
        Ok(url) => exercise(url);
        Error(_) => stdout.println("invalid URL");
    }}
}}"#,
            address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved WebSocket client");
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "BodyTooLarge\nsent text\ntext:server-text\nbinary:2\nping:5\nsent binary\nclosed\n"
    );
    server.join().unwrap();
}

#[test]
fn bundled_std_http2_websocket_client_uses_custom_trust_roots() {
    use futures_util::{SinkExt, StreamExt};
    use hyper::body::Incoming;
    use hyper::service::service_fn;
    use hyper::{Request, Response};
    use hyper_util::rt::TokioIo;
    use tokio_tungstenite::tungstenite::{Message, protocol::Role};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let port = address.port();
    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let peer = std::thread::spawn(move || {
        use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let (socket, _) = listener.accept().await.unwrap();
            let mut config = tokio_rustls::rustls::ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(
                    vec![CertificateDer::from(certificate.to_vec())],
                    PrivateKeyDer::try_from(private_key.to_vec()).unwrap(),
                )
                .unwrap();
            config.alpn_protocols = vec![b"h2".to_vec()];
            let tls = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config))
                .accept(socket)
                .await
                .unwrap();
            let service = service_fn(|mut request: Request<Incoming>| async move {
                assert_eq!(request.method(), hyper::Method::CONNECT);
                assert_eq!(request.uri().path(), "/socket");
                assert_eq!(
                    request
                        .extensions()
                        .get::<hyper::ext::Protocol>()
                        .unwrap()
                        .as_str(),
                    "websocket"
                );
                assert_eq!(
                    request.headers().get("origin").unwrap(),
                    "https://app.example"
                );
                assert_eq!(
                    request.headers().get("sec-websocket-protocol").unwrap(),
                    "zirk.h2.v1"
                );
                let on_upgrade = hyper::upgrade::on(&mut request);
                tokio::spawn(async move {
                    let upgraded = on_upgrade.await.unwrap();
                    let io = TokioIo::new(upgraded);
                    let mut websocket =
                        tokio_tungstenite::WebSocketStream::from_raw_socket(io, Role::Server, None)
                            .await;
                    while let Some(message) = websocket.next().await {
                        match message.unwrap() {
                            Message::Text(text) => {
                                websocket
                                    .send(Message::Text(format!("echo:{text}").into()))
                                    .await
                                    .unwrap();
                            }
                            Message::Close(_) => {
                                websocket.flush().await.unwrap();
                                break;
                            }
                            _ => panic!("unexpected WebSocket frame"),
                        }
                    }
                });
                Ok::<_, std::convert::Infallible>(
                    Response::builder()
                        .status(hyper::StatusCode::OK)
                        .header("sec-websocket-protocol", "zirk.h2.v1")
                        .body(http_body_util::Full::new(bytes::Bytes::new()))
                        .unwrap(),
                )
            });
            let _ = hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                .enable_connect_protocol()
                .serve_connection(TokioIo::new(tls), service)
                .await;
        });
    });

    let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
    let bytes = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let project = workspace("approved_std_http2_websocket_client");
    let home = workspace("approved_std_http2_websocket_client_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!("project \"std.http2.websocket.client.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"https://127.0.0.1:{port}\"]; during: runtime; }}\n}}\n}}\n"),
    ).unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(r#"import {{ HTTPWebSocket, HTTPWebSocketMessage, URL }} from std.http;
import {{ stdout }} from std.io;
fn ignore(): Void {{ return; }}
fn main(): Void {{
    mut root: Array<Byte> = [{root}];
    mut roots: Array<Array<Byte>> = [root];
    mut protocols: List<String> = List();
    protocols.add("zirk.h2.v1");
    match URL.parse("https://127.0.0.1:{port}/socket") {{
        Error(_) => stdout.println("bad url");
        Ok(url) => match HTTPWebSocket.connect_with_options_and_trust_roots(url, "https://app.example", protocols, roots, false) {{
            Error(error) => stdout.println("connect:" + error.to_string());
            Ok(socket) => {{
                match socket.send(HTTPWebSocketMessage.Text("hello")) {{
                    Error(error) => stdout.println("send:" + error.to_string());
                    Ok(_) => match socket.receive() {{
                        Error(error) => stdout.println("receive:" + error.to_string());
                        Ok(message) => match message {{
                            HTTPWebSocketMessage.Text(text) => stdout.println(text);
                            _ => stdout.println("unexpected frame");
                        }};
                    }};
                }}
                match socket.close() {{ Ok(_) => ignore(); Error(_) => ignore(); }};
            }}
        }};
    }}
}}"#, root = bytes(root)),
    ).unwrap();
    seed_exact_test_consent(&project, &home);
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "echo:hello\n"
    );
    peer.join().unwrap();
}

#[test]
fn bundled_std_http3_server_api_uses_the_official_host_binding() {
    let project = workspace("bundled_std_http3_server_api");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.http.http3.server.api.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { network.udp.listen; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"import { HTTPServer, HTTPRequest, HTTPResponse } from std.http;
import { stdout } from std.io;
fn main(): Void {
    mut certificates: Array<Array<Byte>> = [];
    mut private_key: Array<Byte> = [];
    match HTTPServer.serve_http3(
        "udp://127.0.0.1:8443",
        certificates,
        private_key,
        1,
        1,
        (request: HTTPRequest): HTTPResponse => HTTPResponse.from_text(200, "ok"),
    ) {
        Error(error) => stdout.println(error.to_string());
        Ok(count) => stdout.println(count);
    }
}"#,
    )
    .unwrap();

    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "Protocol\n"
    );
}

#[test]
fn bundled_http_server_control_is_shareable_idempotent_and_options_are_validated() {
    let project = workspace("http_server_control_api");
    let home = workspace("http_server_control_api_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project \"http.server.control.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {\nenvironment {\nread: { names: [\"HTTP_CONTROL_FIXTURE\"]; during: runtime; }\n}\n}\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"import { HTTPServerControl, HTTPServerOptions } from std.http;
import { stdout } from std.io;
fn main(): Void {
    match HTTPServerOptions.create(max_requests: 8, max_connections: 3, drain_timeout_ms: 500) {
        Error(_) => stdout.println("options-error");
        Ok(_) => stdout.println("options-ok");
    }
    match HTTPServerOptions.create(max_connections: 0) {
        Error(_) => stdout.println("invalid-options-rejected");
        Ok(_) => stdout.println("invalid-options-accepted");
    }
    match HTTPServerControl.create() {
        Error(_) => stdout.println("control-error");
        Ok(control) => {
            match control.request_shutdown() {
                Error(_) => stdout.println("shutdown-error");
                Ok(_) => stdout.println("shutdown-requested");
            }
            match control.request_shutdown() {
                Error(_) => stdout.println("repeat-error");
                Ok(_) => stdout.println("shutdown-requested-again");
            }
        }
    }
}"#,
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("HTTP_CONTROL_FIXTURE", "ok")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "options-ok\ninvalid-options-rejected\nshutdown-requested\nshutdown-requested-again\n"
    );
}

#[test]
fn bundled_tcp_http_server_shutdown_honors_control_and_closes_resource() {
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);

    let project = workspace("http_server_tcp_shutdown");
    let home = workspace("http_server_tcp_shutdown_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"http.server.tcp.shutdown.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"{}\"]; during: runtime; }}\n}}\n}}\n",
            address
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPRequest, HTTPResponse, HTTPServer, HTTPServerControl, HTTPServerOptions }} from std.http;
import {{ TCPListener }} from std.net::tcp;
import {{ stdout }} from std.io;
fn handle(request: HTTPRequest): HTTPResponse {{ return HTTPResponse.from_text(200, "ok"); }}
fn request_stop(control: HTTPServerControl): Int32 {{
    Timer.sleep(25ms);
    _ = control.request_shutdown();
    return 0;
}}
fn serve(control: HTTPServerControl, options: HTTPServerOptions): Int32 {{
    return match TCPListener.bind("tcp://127.0.0.1:{}") {{
        Error(_) => {{ stdout.println("listener-error"); 1; }}
        Ok(listener) => match HTTPServer.serve_until_shutdown(listener, control, options, handle) {{
            Ok(count) => {{ stdout.println("stopped:" + count.to_string()); 0; }}
            Error(error) => {{ stdout.println("server-error:" + error.to_string()); 1; }}
        }}
    }};
}}
fn main(): Void {{
    match HTTPServerControl.create() {{
        Error(_) => stdout.println("control-error");
        Ok(control) => match HTTPServerOptions.create() {{
            Error(_) => stdout.println("options-error");
            Ok(options) => {{
                inmut::strict shared_control = control;
                inmut::strict shared_options = options;
                mut result = Concurrent.of(
                    (): Int32 => request_stop(shared_control),
                    (): Int32 => serve(shared_control, shared_options),
                ).settled();
                _ = result;
                stdout.println("joined");
            }}
        }}
    }}
}}"#,
            address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "stopped:0\njoined\n"
    );
    std::net::TcpListener::bind(address).expect("controlled server shutdown closes its listener");
}

#[test]
fn bundled_std_http3_websocket_server_fails_closed_without_runtime_feature() {
    let project = workspace("bundled_std_http3_websocket_server");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.http.http3.websocket.server.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { network.udp.listen; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"import { HTTPError, HTTPServer, HTTPWebSocket } from std.http;
import { stdout } from std.io;
fn handle(socket: HTTPWebSocket): Void { _ = socket.close(); }
fn main(): Void {
    mut certificates: Array<Array<Byte>> = [];
    mut private_key: Array<Byte> = [];
    mut origins: List<String> = List();
    mut protocols: List<String> = List();
    match HTTPServer.serve_http3_websocket_once(
        "udp://127.0.0.1:8444", certificates, private_key, "/socket",
        origins, protocols, 1, handle,
    ) {
        Error(error) => stdout.println(error.to_string());
        Ok(_) => stdout.println("served");
    }
}"#,
    )
    .unwrap();

    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "Protocol\n"
    );
}

#[test]
fn bundled_std_http3_websocket_fails_closed_without_http3_runtime_feature() {
    let project = workspace("bundled_std_http3_websocket_client");
    let home = workspace("bundled_std_http3_websocket_client_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project \"std.http.http3.websocket.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {\nnetwork {\nconnect: { origins: [\"https://127.0.0.1:443\"]; during: runtime; }\n}\n}\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"import { HTTPWebSocket, URL } from std.http;
import { stdout } from std.io;
fn main(): Void {
    mut protocols: List<String> = List();
    mut root: Array<Byte> = [1 as Byte];
    mut roots: Array<Array<Byte>> = [root];
    match URL.parse("https://127.0.0.1/socket") {
        Error(_) => stdout.println("InvalidUrl");
        Ok(url) => {
            match HTTPWebSocket.connect_http3(url, "https://app.example", protocols) {
                Error(error) => stdout.println(error.to_string());
                Ok(_) => stdout.println("connected");
            }
            match HTTPWebSocket.connect_http3_with_trust_roots(
                url, "https://app.example", protocols, roots,
            ) {
                Error(error) => stdout.println(error.to_string());
                Ok(_) => stdout.println("connected with roots");
            }
        }
    }
}"#,
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "Protocol\nProtocol\n"
    );
}

#[test]
fn bundled_std_http1_client_interoperates_with_independent_hyper_peer() {
    use hyper::service::service_fn;
    use std::convert::Infallible;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let peer = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let (socket, _) = listener.accept().unwrap();
            socket.set_nonblocking(true).unwrap();
            let socket = tokio::net::TcpStream::from_std(socket).unwrap();
            let service = service_fn(
                |request: hyper::Request<hyper::body::Incoming>| async move {
                    assert_eq!(request.method(), hyper::Method::GET);
                    assert_eq!(request.uri().path(), "/interop");
                    Ok::<_, Infallible>(hyper::Response::new(http_body_util::Full::new(
                        bytes::Bytes::from_static(b"hyper-http1-peer"),
                    )))
                },
            );
            hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
                .await
                .unwrap();
        });
    });

    let project = workspace("approved_std_http1_hyper_peer");
    let home = workspace("approved_std_http1_hyper_peer_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let origin = format!("http://127.0.0.1:{}", address.port());
    std::fs::write(
        project.join(".zkinit"),
        format!("project \"std.http1.hyper.peer.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ HTTP, URL }} from std.http;\nimport {{ stdout }} from std.io;\nfn main(): Void {{\nmatch URL.parse(\"{origin}/interop\") {{\nError(_) => stdout.println(\"URL parse failed\");\nOk(url) => match HTTP.get(url) {{\nError(error) => stdout.println(error.to_string());\nOk(response) => {{ stdout.println(response.status_code()); stdout.println(response.protocol().to_string()); match response.text() {{ Ok(body) => stdout.println(body); Error(error) => stdout.println(error.to_string()); }} }}\n}}\n}}\n}}"
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run compiled-Zirk HTTP/1.1 client against Hyper peer");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "200\nHTTP1\nhyper-http1-peer\n"
    );
    peer.join().unwrap();
}

#[test]
fn bundled_std_http_client_reuses_connection_and_scopes_cookie_jar() {
    use std::io::{BufRead, BufReader, Read};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        for request_index in 0..25 {
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let expected_method = match request_index {
                22 => "POST",
                23 => "QUERY",
                _ => "GET",
            };
            let expected_path = if request_index == 24 {
                "/duplicate-location"
            } else {
                "/client"
            };
            assert_eq!(
                request_line,
                format!("{expected_method} {expected_path} HTTP/1.1\r\n")
            );
            let mut cookie_seen = false;
            let mut json_content_type = false;
            let mut content_length = 0usize;
            let mut chunked = false;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
                if header.to_ascii_lowercase().starts_with("cookie:") {
                    cookie_seen = header.contains("session=secret");
                }
                if header.to_ascii_lowercase().starts_with("content-length:") {
                    content_length = header[15..].trim().parse().unwrap();
                }
                if header
                    .to_ascii_lowercase()
                    .starts_with("transfer-encoding: chunked")
                {
                    chunked = true;
                }
                if request_index == 22
                    && header
                        .to_ascii_lowercase()
                        .starts_with("content-type: application/json")
                {
                    json_content_type = true;
                }
            }
            assert_eq!(cookie_seen, request_index > 0);
            if request_index == 22 {
                assert!(
                    json_content_type,
                    "JSON client body must set its media type"
                );
            }
            if request_index == 22 {
                assert_eq!(content_length, 4);
                let mut body = vec![0; content_length];
                reader.read_exact(&mut body).unwrap();
                assert_eq!(body, b"true");
            } else if request_index == 23 {
                assert!(chunked, "stream upload must use HTTP/1.1 chunked framing");
                let mut body = Vec::new();
                loop {
                    let mut size = String::new();
                    reader.read_line(&mut size).unwrap();
                    let size = usize::from_str_radix(size.trim(), 16).unwrap();
                    if size == 0 {
                        let mut ending = String::new();
                        reader.read_line(&mut ending).unwrap();
                        break;
                    }
                    let start = body.len();
                    body.resize(start + size, 0);
                    reader.read_exact(&mut body[start..]).unwrap();
                    let mut ending = [0; 2];
                    reader.read_exact(&mut ending).unwrap();
                    assert_eq!(&ending, b"\r\n");
                }
                assert_eq!(body, b"streamed-client-body");
            } else if content_length > 0 {
                let mut body = vec![0; content_length];
                reader.read_exact(&mut body).unwrap();
            }
            let stream = reader.get_mut();
            if request_index == 0 {
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nSet-Cookie: session=secret; Path=/; HttpOnly\r\nContent-Length: 1\r\n\r\na")
                    .unwrap();
            } else if (1..=20).contains(&request_index) {
                stream
                    .write_all(
                        b"HTTP/1.1 302 Redirect\r\nLocation: /client\r\nContent-Length: 0\r\n\r\n",
                    )
                    .unwrap();
            } else if request_index == 23 {
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nb")
                    .unwrap();
            } else if request_index == 24 {
                stream
                    .write_all(
                        b"HTTP/1.1 302 Redirect\r\nLocation: /first\r\nLocation: /second\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
            } else {
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nb")
                    .unwrap();
            }
            stream.flush().unwrap();
        }
        let mut reader = reader;
        let mut tail = Vec::new();
        reader.read_to_end(&mut tail).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        assert_eq!(request_line, "GET /external HTTP/1.1\r\n");
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
        }
        reader.into_inner().write_all(
            b"HTTP/1.1 302 Redirect\r\nLocation: http://127.0.0.1:1/private\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ).unwrap();
    });

    let project = workspace("approved_std_http_client");
    let home = workspace("approved_std_http_client_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.client.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ HTTPClient, HTTPClientOptions, HTTPError, HTTPMethod, HTTPBody, HTTPHeaders, URL }} from std.http;\nimport {{ stdout }} from std.io;\nfn client_with_options(): Result<HTTPClient, HTTPError> {{ return match HTTPClientOptions.create(connect_timeout_ms: 5000, response_headers_timeout_ms: 30000, response_idle_timeout_ms: 30000, max_origins: 2) {{ Ok(options) => {{ stdout.println(options.connect_timeout_ms()); stdout.println(options.response_headers_timeout_ms()); stdout.println(options.response_idle_timeout_ms()); stdout.println(options.max_origins()); HTTPClient.create_with_options(options); }} Error(error) => Error<HTTPClient, HTTPError>(error); }}; }}\nfn main(): Void {{\nmatch URL.parse(\"http://127.0.0.1:{}/client\") {{\nOk(url) => {{ match HTTPClient.create(0) {{ Ok(_) => stdout.println(\"invalid client bounds accepted\"); Error(_) => stdout.println(\"invalid client bounds rejected\"); }} match HTTPClientOptions.create(connect_timeout_ms: 0) {{ Ok(_) => stdout.println(\"invalid connect timeout accepted\"); Error(_) => stdout.println(\"invalid connect timeout rejected\"); }} match HTTPClientOptions.create(response_headers_timeout_ms: 0) {{ Ok(_) => stdout.println(\"invalid headers timeout accepted\"); Error(_) => stdout.println(\"invalid headers timeout rejected\"); }} match HTTPClientOptions.create(response_idle_timeout_ms: 0) {{ Ok(_) => stdout.println(\"invalid idle timeout accepted\"); Error(_) => stdout.println(\"invalid idle timeout rejected\"); }} match HTTPClientOptions.create(connect_timeout_ms: 3600001) {{ Ok(_) => stdout.println(\"oversized timeout accepted\"); Error(_) => stdout.println(\"oversized timeout rejected\"); }} match HTTPClientOptions.create(max_origins: 33) {{ Ok(_) => stdout.println(\"oversized pool accepted\"); Error(_) => stdout.println(\"oversized pool rejected\"); }} match client_with_options() {{\nOk(client) => {{\nmatch client.enable_cookies() {{ Ok(_) => stdout.println(\"cookies enabled\"); Error(_) => stdout.println(\"cookie setup failed\"); }}\nmatch client.clear_cookies() {{ Ok(_) => stdout.println(\"cookies cleared\"); Error(_) => stdout.println(\"cookie clear failed\"); }}\ninmut empty: Array<Byte> = [];\nmatch client.request(HTTPMethod.Get, url, empty, HTTPHeaders.create()) {{ Ok(first) => stdout.println(first.status_code()); Error(_) => stdout.println(\"first request failed\"); }}\nmatch client.get_following(url, 20) {{ Ok(redirected) => stdout.println(redirected.status_code()); Error(_) => stdout.println(0); }}\nmatch client.request_body(HTTPMethod.Post, url, HTTPBody.Json(\"not-json\")) {{ Error(error) => match error {{ HTTPError.InvalidJson => stdout.println(\"invalid client JSON rejected\"); _ => stdout.println(\"invalid client JSON accepted\"); }}; Ok(_) => stdout.println(\"invalid client JSON accepted\"); }} match client.request_body(HTTPMethod.Post, url, HTTPBody.Json(\"true\")) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}\nmut stream_headers = HTTPHeaders.create(); _ = stream_headers.add(\"content-type\", \"application/query+json\"); match client.request_body(HTTPMethod.Query, url, HTTPBody.Stream(stream_headers, (index: UInt64): Array<Byte> => match index as Int32 {{ 0 => [115 as Byte, 116 as Byte, 114 as Byte, 101 as Byte, 97 as Byte, 109 as Byte, 101 as Byte, 100 as Byte, 45 as Byte]; 1 => [99 as Byte, 108 as Byte, 105 as Byte, 101 as Byte, 110 as Byte, 116 as Byte, 45 as Byte, 98 as Byte, 111 as Byte, 100 as Byte, 121 as Byte]; _ => {{ mut stream_done: Array<Byte> = Array(0); stream_done; }}; }})) {{ Ok(extension) => stdout.println(extension.status_code()); Error(_) => stdout.println(\"stream request failed\"); }}\nmatch URL.resolve(url, \"duplicate-location\") {{ Ok(target) => match client.get_following(target, 1) {{ Ok(_) => stdout.println(\"ambiguous reusable redirect followed\"); Error(error) => stdout.println(error.to_string()); }} Error(_) => stdout.println(\"duplicate reusable URL failed\"); }}\nmatch URL.resolve(url, \"external\") {{ Ok(external) => match client.get_following(external, 1) {{ Ok(_) => stdout.println(\"external client redirect allowed\"); Error(error) => stdout.println(error.to_string()); }} Error(_) => stdout.println(\"external client URL failed\"); }}\nmatch client.close() {{ Ok(_) => stdout.println(\"client closed\"); Error(_) => stdout.println(\"client close failed\"); }} match client.close() {{ Ok(_) => stdout.println(\"client close idempotent\"); Error(_) => stdout.println(\"second client close failed\"); }}\n}}\nError(_) => stdout.println(\"client creation failed\");\n}} }}\nError(_) => stdout.println(\"invalid URL\");\n}}\n}}",
            address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved reusable HTTP client program");
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "invalid client bounds rejected\ninvalid connect timeout rejected\ninvalid headers timeout rejected\ninvalid idle timeout rejected\noversized timeout rejected\noversized pool rejected\n5000\n30000\n30000\n2\ncookies enabled\ncookies cleared\n200\n200\ninvalid client JSON rejected\n200\n200\nProtocol\nPermissionDenied\nclient closed\nclient close idempotent\n"
    );
    server.join().unwrap();
}

#[test]
fn reusable_client_redirect_policy_preserves_method_and_strips_cross_origin_credentials() {
    use std::io::{BufRead, BufReader, Read};

    let first_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let first_address = first_listener.local_addr().unwrap();
    let second_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let second_address = second_listener.local_addr().unwrap();
    let second_port = second_address.port();
    let first_server = std::thread::spawn(move || {
        let (stream, _) = first_listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        assert_eq!(request_line, "POST /start HTTP/1.1\r\n");
        let mut authorization_seen = false;
        let mut session_credential_seen = false;
        let mut client_token_seen = false;
        let mut appended_client_token_seen = false;
        let mut request_header_seen = false;
        let mut chunked = false;
        let mut content_length = 0usize;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
            if header.to_ascii_lowercase().starts_with("authorization:") {
                authorization_seen = header.contains("Bearer redirect-secret");
            }
            if header
                .to_ascii_lowercase()
                .starts_with("x-session-credential:")
            {
                session_credential_seen = header.contains("session-secret");
            }
            if header.to_ascii_lowercase().starts_with("x-client-token:") {
                client_token_seen |= header.contains("client-secret");
                appended_client_token_seen |= header.contains("later-client-secret");
            }
            if header.to_ascii_lowercase().starts_with("x-request:") {
                request_header_seen = header.contains("keep");
            }
            if header.to_ascii_lowercase().starts_with("content-length:") {
                content_length = header[15..].trim().parse().unwrap();
            }
            if header
                .to_ascii_lowercase()
                .starts_with("transfer-encoding:")
            {
                chunked = header.to_ascii_lowercase().contains("chunked");
            }
        }
        assert!(authorization_seen);
        assert!(session_credential_seen);
        assert!(client_token_seen);
        assert!(appended_client_token_seen);
        assert!(request_header_seen);
        let mut body = Vec::new();
        if chunked {
            loop {
                let mut size_line = String::new();
                reader.read_line(&mut size_line).unwrap();
                let size = usize::from_str_radix(size_line.trim(), 16).unwrap();
                if size == 0 {
                    let mut terminator = String::new();
                    reader.read_line(&mut terminator).unwrap();
                    break;
                }
                let offset = body.len();
                body.resize(offset + size, 0);
                reader.read_exact(&mut body[offset..]).unwrap();
                let mut terminator = [0; 2];
                reader.read_exact(&mut terminator).unwrap();
                assert_eq!(&terminator, b"\r\n");
            }
        } else {
            body.resize(content_length, 0);
            reader.read_exact(&mut body).unwrap();
        }
        assert_eq!(body, b"payload");
        reader.into_inner().write_all(
            format!(
                "HTTP/1.1 303 See Other\r\nLocation: http://127.0.0.1:{}/final?token=redirect-secret#fragment-secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                second_address.port()
            )
            .as_bytes(),
        ).unwrap();
    });
    let second_server = std::thread::spawn(move || {
        let (stream, _) = second_listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        assert_eq!(
            request_line,
            "GET /final?token=redirect-secret HTTP/1.1\r\n"
        );
        let mut authorization_seen = false;
        let mut session_credential_seen = false;
        let mut client_token_seen = false;
        let mut request_header_seen = false;
        let mut content_length = None;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
            if header.to_ascii_lowercase().starts_with("authorization:") {
                authorization_seen = true;
            }
            if header
                .to_ascii_lowercase()
                .starts_with("x-session-credential:")
            {
                session_credential_seen = true;
            }
            if header.to_ascii_lowercase().starts_with("x-client-token:") {
                client_token_seen = true;
            }
            if header.to_ascii_lowercase().starts_with("x-request:") {
                request_header_seen = header.contains("keep");
            }
            if header.to_ascii_lowercase().starts_with("content-length:") {
                content_length = Some(header[15..].trim().parse::<usize>().unwrap());
            }
        }
        assert!(
            !authorization_seen,
            "credentials must be stripped cross-origin"
        );
        assert!(
            !session_credential_seen,
            "explicitly sensitive custom headers must be stripped cross-origin"
        );
        assert!(
            !client_token_seen,
            "headers set as sensitive must be stripped cross-origin"
        );
        assert!(
            request_header_seen,
            "non-sensitive headers should be preserved"
        );
        assert_eq!(content_length, None, "303 GET must not carry the old body");
        reader
            .into_inner()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .unwrap();
    });

    let project = workspace("approved_std_http_generic_redirect");
    let home = workspace("approved_std_http_generic_redirect_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.generic-redirect.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\", \"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            first_address.port(), second_address.port()
        ),
    ).unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPClient, HTTPHeaders, HTTPMethod, HTTPBody, HTTPRedirectPolicy, HTTPRedirectResult, HTTPResponse, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match URL.parse("http://127.0.0.1:{}/start") {{
        Error(_) => stdout.println("url error");
        Ok(url) => match HTTPClient.create() {{
            Error(_) => stdout.println("client error");
            Ok(client) => {{
                mut headers = HTTPHeaders.create();
                _ = headers.add("authorization", "Bearer redirect-secret");
                _ = headers.add_sensitive("X-Session-Credential", "old-session-secret");
                _ = headers.set("X-Session-Credential", "session-secret");
                _ = headers.set_sensitive("X-Client-Token", "client-secret");
                _ = headers.add("X-Client-Token", "later-client-secret");
                _ = headers.add("x-request", "keep");
                match client.request_body_following_with_history(HTTPMethod.Post, url, HTTPBody.Stream(headers, (index: UInt64): Array<Byte> => match index as Int32 {{
                    0 => [112 as Byte, 97 as Byte, 121 as Byte, 108 as Byte, 111 as Byte, 97 as Byte, 100 as Byte];
                    _ => {{ mut done: Array<Byte> = Array(0); done; }};
                }}), HTTPRedirectPolicy.Follow, 2) {{
                    Ok(redirected) => {{ mut response = redirected.response(); stdout.println(response.status_code()); stdout.println(HTTPRedirectResult.format_hop(HTTPMethod.Get, 302, "https://user:secret@example.com/path?token=secret#fragment-secret")); for hop in redirected.history() {{ stdout.println(hop); }} stdout.println(redirected.history_json()); mut fabricated = HTTPRedirectResult.from_client(HTTPResponse.from_text(200, ""), "GET 302 https://example.com/private?credential=factory-secret#fragment\nPOST 999 https://invalid.example/"); stdout.println(fabricated.history_json()); match response.text() {{ Ok(text) => stdout.println(text); Error(_) => stdout.println("invalid body"); }}; }}
                    Error(error) => stdout.println(error.to_string());
                }}
                _ = client.close();
                stdout.println("client closed");
            }}
        }};
    }}
}}
"#,
            first_address.port()
        ),
    ).unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved generic redirect fixture");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        format!(
            "200\nGET 302 https://example.com/path?redacted\nPOST 303 http://127.0.0.1:{}/final?redacted\n[\"POST 303 http://127.0.0.1:{}/final?redacted\"]\n[\"GET 302 https://example.com/private?redacted\"]\nok\nclient closed\n",
            second_port, second_port
        )
    );
    first_server.join().unwrap();
    second_server.join().unwrap();
}

#[test]
fn reusable_client_preserves_body_variants_for_method_preserving_redirects() {
    use std::io::{BufRead, BufReader, Read};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for status in [301, 302, 307, 308] {
            for body_kind in 0..4 {
                for redirect in [true, false] {
                    let (stream, _) = listener.accept().unwrap();
                    let mut reader = BufReader::new(stream);
                    let mut request_line = String::new();
                    reader.read_line(&mut request_line).unwrap();
                    let path = if redirect { "/start" } else { "/final" };
                    assert_eq!(request_line, format!("POST {path} HTTP/1.1\r\n"));
                    let mut content_type = String::new();
                    let mut content_length = None;
                    loop {
                        let mut header = String::new();
                        reader.read_line(&mut header).unwrap();
                        if header == "\r\n" || header.is_empty() {
                            break;
                        }
                        if header.to_ascii_lowercase().starts_with("content-type:") {
                            content_type = header[13..].trim().to_ascii_lowercase();
                        }
                        if header.to_ascii_lowercase().starts_with("content-length:") {
                            content_length = Some(header[15..].trim().parse::<usize>().unwrap());
                        }
                    }
                    let length = content_length.expect("JSON body must have Content-Length");
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body).unwrap();
                    let (expected_type, expected_body) = match body_kind {
                        0 => ("application/json", b"7".to_vec()),
                        1 => ("application/octet-stream", vec![7]),
                        2 => (
                            "application/x-www-form-urlencoded",
                            b"q=hello+world".to_vec(),
                        ),
                        3 => {
                            let mut expected = b"--zirk-boundary\r\nContent-Disposition: form-data; name=\"upload\"; filename=\"sample.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n".to_vec();
                            expected.extend_from_slice(&[0, 255, b'\r', b'\n']);
                            expected.extend_from_slice(b"\r\n--zirk-boundary--\r\n");
                            ("multipart/form-data; boundary=\"zirk-boundary\"", expected)
                        }
                        _ => unreachable!(),
                    };
                    assert_eq!(
                        content_type, expected_type,
                        "body media type must survive {status} replay"
                    );
                    assert_eq!(
                        body, expected_body,
                        "body variant {body_kind} must survive {status} replay"
                    );

                    if redirect {
                        reader
                        .get_mut()
                        .write_all(
                            format!("HTTP/1.1 {status} Redirect\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes(),
                        )
                        .unwrap();
                    } else {
                        reader
                        .get_mut()
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .unwrap();
                    }
                }
            }
        }
    });

    let project = workspace("approved_std_http_body_method_redirects");
    let home = workspace("approved_std_http_body_method_redirects_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let origin = format!("http://127.0.0.1:{}", address.port());
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.body-method-redirects.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPBody, HTTPClient, HTTPFormData, HTTPMethod, HTTPMultipartBuilder, HTTPRedirectPolicy, URL }} from std.http;
import {{ stdout }} from std.io;
fn redirect_body(kind: Int32): HTTPBody {{
    return match kind {{
        0 => HTTPBody.Json("7");
        1 => HTTPBody.Bytes([7 as Byte]);
        2 => {{ mut form = HTTPFormData.create(); _ = form.add("q", "hello world"); HTTPBody.Form(form); }}
        3 => {{ mut multipart = HTTPMultipartBuilder.create(); _ = multipart.add("upload", [0 as Byte, 255 as Byte, 13 as Byte, 10 as Byte], "sample.bin", "application/octet-stream"); HTTPBody.Multipart(multipart, "zirk-boundary"); }}
        _ => {{ mut empty: Array<Byte> = []; HTTPBody.Bytes(empty); }}
    }};
}}
fn main(): Void {{
    match URL.parse("{origin}/start") {{
        Error(_) => stdout.println("url error");
        Ok(url) => match HTTPClient.create() {{
            Error(_) => stdout.println("client error");
            Ok(client) => {{
                mut status_index: Int32 = 0;
                while status_index < 4 {{
                    mut body_kind: Int32 = 0;
                    while body_kind < 4 {{
                        match client.request_body_following(HTTPMethod.Post, url, redirect_body(body_kind), HTTPRedirectPolicy.Follow, 1) {{
                            Error(error) => stdout.println(error.to_string());
                            Ok(response) => stdout.println(response.status_code());
                        }}
                        body_kind += 1;
                    }}
                    status_index += 1;
                }}
                _ = client.close();
                stdout.println("client closed");
            }}
        }};
    }}
}}
"#
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved JSON redirect fixture");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        format!("{}client closed\n", "200\n".repeat(16))
    );
    server.join().unwrap();
}

#[test]
fn reusable_client_307_restarts_deterministic_stream_from_zero() {
    use std::io::{BufRead, BufReader, Read};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for redirect in [true, false] {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let path = if redirect { "/start" } else { "/final" };
            assert_eq!(request_line, format!("POST {path} HTTP/1.1\r\n"));
            let mut chunked = false;
            let mut sensitive_header_seen = false;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
                if header
                    .to_ascii_lowercase()
                    .starts_with("transfer-encoding:")
                {
                    chunked = header.to_ascii_lowercase().contains("chunked");
                }
                if header
                    .to_ascii_lowercase()
                    .starts_with("x-session-credential:")
                {
                    sensitive_header_seen = header.contains("same-origin-secret");
                }
            }
            assert!(chunked, "HTTPBody.Stream must use chunked framing");
            assert!(
                sensitive_header_seen,
                "same-origin redirects must retain explicitly sensitive headers"
            );
            let mut body = Vec::new();
            loop {
                let mut size_line = String::new();
                reader.read_line(&mut size_line).unwrap();
                let size = usize::from_str_radix(size_line.trim(), 16).unwrap();
                if size == 0 {
                    let mut trailer_end = String::new();
                    reader.read_line(&mut trailer_end).unwrap();
                    assert_eq!(trailer_end, "\r\n");
                    break;
                }
                let offset = body.len();
                body.resize(offset + size, 0);
                reader.read_exact(&mut body[offset..]).unwrap();
                let mut chunk_end = [0; 2];
                reader.read_exact(&mut chunk_end).unwrap();
                assert_eq!(&chunk_end, b"\r\n");
            }
            assert_eq!(body, b"replay", "producer must restart at chunk zero");
            if redirect {
                reader
                    .get_mut()
                    .write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
            } else {
                reader
                    .get_mut()
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .unwrap();
            }
        }
    });

    let project = workspace("approved_std_http_stream_307_redirect");
    let home = workspace("approved_std_http_stream_307_redirect_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let origin = format!("http://127.0.0.1:{}", address.port());
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.stream-307.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPBody, HTTPClient, HTTPHeaders, HTTPMethod, HTTPRedirectPolicy, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match URL.parse("{origin}/start") {{
        Error(_) => stdout.println("url error");
        Ok(url) => match HTTPClient.create() {{
            Error(_) => stdout.println("client error");
            Ok(client) => {{
                mut headers = HTTPHeaders.create();
                _ = headers.add("content-type", "application/octet-stream");
                _ = headers.add_sensitive("X-Session-Credential", "same-origin-secret");
                match client.request_body_following(HTTPMethod.Post, url, HTTPBody.Stream(headers, (index: UInt64): Array<Byte> => match index as Int32 {{
                    0 => [114 as Byte, 101 as Byte];
                    1 => [112 as Byte, 108 as Byte, 97 as Byte, 121 as Byte];
                    _ => {{ mut done: Array<Byte> = Array(0); done; }};
                }}), HTTPRedirectPolicy.Follow, 1) {{
                    Error(error) => stdout.println(error.to_string());
                    Ok(response) => stdout.println(response.status_code());
                }}
                _ = client.close();
                stdout.println("client closed");
            }}
        }};
    }}
}}
"#
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved streamed redirect fixture");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "200\nclient closed\n"
    );
    server.join().unwrap();
}

#[test]
fn reusable_client_303_preserves_head_and_discards_request_body() {
    use std::io::{BufRead, BufReader, Read};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        assert_eq!(request_line, "HEAD /start HTTP/1.1\r\n");
        let mut body_length = None;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
            if header.to_ascii_lowercase().starts_with("content-length:") {
                body_length = Some(header[15..].trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; body_length.expect("initial HEAD JSON body has a length")];
        reader.read_exact(&mut body).unwrap();
        assert_eq!(body, b"7");
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 303 See Other\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();

        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        assert_eq!(request_line, "HEAD /final HTTP/1.1\r\n");
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
            assert!(
                !header.to_ascii_lowercase().starts_with("content-length:")
                    && !header
                        .to_ascii_lowercase()
                        .starts_with("transfer-encoding:"),
                "303 HEAD follow-up must not include the original request body"
            );
        }
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });

    let project = workspace("approved_std_http_head_303_redirect");
    let home = workspace("approved_std_http_head_303_redirect_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let origin = format!("http://127.0.0.1:{}", address.port());
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.head-303.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPBody, HTTPClient, HTTPMethod, HTTPRedirectPolicy, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match URL.parse("{origin}/start") {{
        Error(_) => stdout.println("url error");
        Ok(url) => match HTTPClient.create() {{
            Error(_) => stdout.println("client error");
            Ok(client) => {{
                match client.request_body_following(HTTPMethod.Head, url, HTTPBody.Json("7"), HTTPRedirectPolicy.Follow, 1) {{
                    Error(error) => stdout.println(error.to_string());
                    Ok(response) => stdout.println(response.status_code());
                }}
                _ = client.close();
                stdout.println("client closed");
            }}
        }};
    }}
}}
"#
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved HEAD redirect fixture");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "200\nclient closed\n"
    );
    server.join().unwrap();
}

#[test]
fn reusable_client_rejects_ambiguous_redirect_location_without_following() {
    use std::io::{BufRead, BufReader, Read};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        assert_eq!(request_line, "POST /start HTTP/1.1\r\n");
        let mut content_length = 0usize;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
            if header.to_ascii_lowercase().starts_with("content-length:") {
                content_length = header[15..].trim().parse().unwrap();
            }
        }
        let mut body = vec![0; content_length];
        reader.read_exact(&mut body).unwrap();
        assert_eq!(body, b"x");
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 302 Found\r\nLocation: /first\r\nLocation: /second\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        drop(reader.into_inner());
        std::thread::sleep(std::time::Duration::from_millis(100));
        listener.set_nonblocking(true).unwrap();
        assert!(
            matches!(
                listener.accept(),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
            ),
            "ambiguous Location must not trigger a follow-up request"
        );
    });

    let project = workspace("approved_std_http_duplicate_location");
    let home = workspace("approved_std_http_duplicate_location_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let origin = format!("http://127.0.0.1:{}", address.port());
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.duplicate-location.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPBody, HTTPClient, HTTPMethod, HTTPRedirectPolicy, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match URL.parse("{origin}/start") {{
        Error(_) => stdout.println("url error");
        Ok(url) => match HTTPClient.create() {{
            Error(_) => stdout.println("client error");
            Ok(client) => {{
                match client.request_body_following(HTTPMethod.Post, url, HTTPBody.Text("x"), HTTPRedirectPolicy.Follow, 1) {{
                    Error(error) => stdout.println(error.to_string());
                    Ok(response) => stdout.println(response.status_code());
                }}
                _ = client.close();
                stdout.println("client closed");
            }}
        }};
    }}
}}
"#
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run duplicate Location redirect fixture");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "Protocol\nclient closed\n"
    );
    server.join().unwrap();
}

#[test]
fn reusable_client_same_origin_policy_returns_cross_origin_redirect() {
    use std::io::{BufRead, BufReader, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let target_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let target_address = target_listener.local_addr().unwrap();
    target_listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        assert_eq!(request_line, "GET /start HTTP/1.1\r\n");
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
        }
        reader
            .get_mut()
            .write_all(
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{}/blocked\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    target_address.port()
                )
                .as_bytes(),
            )
            .unwrap();
        drop(reader.into_inner());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(
            matches!(
                target_listener.accept(),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
            ),
            "SameOrigin must not connect to a different port"
        );
    });

    let project = workspace("approved_std_http_same_origin_redirect");
    let home = workspace("approved_std_http_same_origin_redirect_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let origin = format!("http://127.0.0.1:{}", address.port());
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.same-origin.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPBody, HTTPClient, HTTPMethod, HTTPRedirectPolicy, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match URL.parse("{origin}/start") {{
        Error(_) => stdout.println("url error");
        Ok(url) => match HTTPClient.create() {{
            Error(_) => stdout.println("client error");
            Ok(client) => {{
                mut empty: Array<Byte> = [];
                match client.request_body_following(HTTPMethod.Get, url, HTTPBody.Bytes(empty), HTTPRedirectPolicy.SameOrigin, 1) {{
                    Error(error) => stdout.println(error.to_string());
                    Ok(response) => stdout.println(response.status_code());
                }}
                _ = client.close();
                stdout.println("client closed");
            }}
        }};
    }}
}}
"#
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved SameOrigin redirect fixture");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "302\nclient closed\n"
    );
    server.join().unwrap();
}

#[test]
fn http_client_options_enforce_response_header_timeout() {
    use std::io::{BufRead, BufReader, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        assert_eq!(request_line, "GET /slow-headers HTTP/1.1\r\n");
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
        let _ = reader
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
    });

    let project = workspace("http_client_header_timeout");
    let home = workspace("http_client_header_timeout_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let origin = format!("http://127.0.0.1:{}", address.port());
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"http.client.header.timeout.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ HTTPClient, HTTPClientOptions, HTTPMethod, HTTPHeaders, URL }} from std.http;\nimport {{ stdout }} from std.io;\nfn main(): Void {{\nmatch URL.parse(\"{origin}/slow-headers\") {{\nError(_) => stdout.println(\"URL error\");\nOk(url) => match HTTPClientOptions.create(connect_timeout_ms: 1000, response_headers_timeout_ms: 25, response_idle_timeout_ms: 1000) {{\nError(_) => stdout.println(\"options error\");\nOk(options) => match HTTPClient.create_with_options(options) {{\nError(_) => stdout.println(\"client error\");\nOk(client) => {{ mut empty: Array<Byte> = []; match client.request(HTTPMethod.Get, url, empty, HTTPHeaders.create()) {{ Error(error) => stdout.println(error.to_string()); Ok(_) => stdout.println(\"late response accepted\"); }} _ = client.close(); stdout.println(\"closed\"); }}\n}}\n}}\n}}\n}}"
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved HTTP timeout fixture");
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "Timeout\nclosed\n"
    );
    server.join().unwrap();
}

#[test]
fn http_client_options_enforce_tls_connect_timeout() {
    use std::io::Read;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut client_hello = [0; 5];
        stream.read_exact(&mut client_hello).unwrap();
        assert_eq!(client_hello[0], 22, "client must start a TLS handshake");
        std::thread::sleep(std::time::Duration::from_millis(300));
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .unwrap();
        let mut buffer = [0; 64];
        let mut received = 0usize;
        loop {
            let count = stream.read(&mut buffer).unwrap();
            if count == 0 {
                break;
            }
            received += count;
            assert!(
                received <= 256,
                "timed-out TLS socket sent excessive trailing data"
            );
        }
    });

    let project = workspace("http_client_tls_connect_timeout");
    let home = workspace("http_client_tls_connect_timeout_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let origin = format!("https://127.0.0.1:{}", address.port());
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"http.client.tls.connect.timeout.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ HTTPClient, HTTPClientOptions, HTTPMethod, HTTPHeaders, URL }} from std.http;\nimport {{ stdout }} from std.io;\nfn main(): Void {{\nmatch URL.parse(\"{origin}/stalled-tls\") {{\nError(_) => stdout.println(\"URL error\");\nOk(url) => match HTTPClientOptions.create(connect_timeout_ms: 100, response_headers_timeout_ms: 1000, response_idle_timeout_ms: 1000) {{\nError(_) => stdout.println(\"options error\");\nOk(options) => match HTTPClient.create_with_options(options) {{\nError(_) => stdout.println(\"client error\");\nOk(client) => {{ mut empty: Array<Byte> = []; match client.request(HTTPMethod.Get, url, empty, HTTPHeaders.create()) {{ Error(error) => stdout.println(error.to_string()); Ok(_) => stdout.println(\"stalled TLS response accepted\"); }} _ = client.close(); stdout.println(\"closed\"); }}\n}}\n}}\n}}\n}}"
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved HTTPS timeout fixture");
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "Timeout\nclosed\n"
    );
    server.join().unwrap();
}

#[test]
fn shared_http_client_serializes_requests_across_concurrent_tasks() {
    use std::io::{BufRead, BufReader, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        for expected_path in ["/one", "/two"] {
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            assert_eq!(request_line, format!("GET {expected_path} HTTP/1.1\r\n"));
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
            }
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .unwrap();
            reader.get_mut().flush().unwrap();
        }
    });

    let project = workspace("approved_shared_http_client");
    let home = workspace("approved_shared_http_client_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.shared.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPClient, HTTPHeaders, HTTPMethod, HTTPResponse, HTTPError, URL }} from std.http;
import {{ stdout }} from std.io;
fn send(client: HTTPClient, url: URL): Result<HTTPResponse, HTTPError> {{
    inmut empty: Array<Byte> = [];
    return client.request(HTTPMethod.Get, url, empty, HTTPHeaders.create());
}}
fn main(): Void {{
    match HTTPClient.create(2) {{
        Error(_) => stdout.println("client creation failed");
        Ok(client) => {{
            match URL.parse("http://127.0.0.1:{}/one") {{
                Error(_) => stdout.println("first URL failed");
                Ok(first_url) => match URL.parse("http://127.0.0.1:{}/two") {{
                    Error(_) => stdout.println("second URL failed");
                    Ok(second_url) => {{
                        concurrent {{
                            inmut first: Result<HTTPResponse, HTTPError> = send(client, first_url);
                            inmut second: Result<HTTPResponse, HTTPError> = send(client, second_url);
                        }}
                        match first {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}
                        match second {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}
                    }}
                }}
            }}
            _ = client.close();
        }}
    }}
}}"#,
            address.port(),
            address.port(),
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run shared HTTP client program");
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "200\n200\n",
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    server.join().unwrap();
}

#[test]
fn cancelled_shared_http_client_close_can_be_retried() {
    use std::io::{BufRead, BufReader, Read};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (first, _) = listener.accept().unwrap();
        let mut first = BufReader::new(first);
        let mut line = String::new();
        first.read_line(&mut line).unwrap();
        assert_eq!(line, "GET /blocked HTTP/1.1\r\n");
        loop {
            let mut header = String::new();
            first.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
        }
        let mut discarded = Vec::new();
        let _ = first.read_to_end(&mut discarded);

        let (second, _) = listener.accept().unwrap();
        let mut second = BufReader::new(second);
        line.clear();
        second.read_line(&mut line).unwrap();
        assert_eq!(line, "GET /retry HTTP/1.1\r\n");
        loop {
            let mut header = String::new();
            second.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
        }
        second
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .unwrap();
        second.get_mut().flush().unwrap();
        let mut tail = Vec::new();
        let _ = second.read_to_end(&mut tail);
    });

    let project = workspace("approved_cancelled_http_client_close");
    let home = workspace("approved_cancelled_http_client_close_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.cancel-close.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPClient, HTTPHeaders, HTTPMethod, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match HTTPClient.create(2) {{
        Error(_) => stdout.println("client creation failed");
        Ok(client) => {{ inmut::strict shared = client; match URL.parse("http://127.0.0.1:{}/blocked") {{
            Error(_) => stdout.println("URL parsing failed");
            Ok(blocked_url) => match URL.parse("http://127.0.0.1:{}/retry") {{
                Error(_) => stdout.println("retry URL parsing failed");
                Ok(retry_url) => {{
                    inmut::strict blocked = blocked_url;
                    inmut::strict retry = retry_url;
                    inmut::strict empty: Array<Byte> = [];
                    mut winner: Int32 = Concurrent.of(
                        (): Int32 => {{ _ = shared.request(HTTPMethod.Get, blocked, empty, HTTPHeaders.create()); return 1; }},
                        (): Int32 => {{ Timer.sleep(10ms); _ = shared.close(); return 2; }},
                        (): Int32 => {{ Timer.sleep(50ms); return 3; }},
                    ).first();
                    match shared.request(HTTPMethod.Get, retry, empty, HTTPHeaders.create()) {{
                        Ok(response) => stdout.println(response.status_code());
                        Error(error) => stdout.println(error.to_string());
                    }}
                    match shared.close() {{ Ok(_) => stdout.println("client closed"); Error(_) => stdout.println("close failed"); }}
                }}
            }}
        }} }}
    }}
}}"#,
            address.port(),
            address.port(),
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run HTTP client close cancellation fixture");
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "200\nclient closed\n"
    );
    server.join().unwrap();
}

#[test]
fn reusable_http_client_retries_safe_requests_and_rejects_unsafe_retry_policy() {
    use std::io::{BufRead, BufReader, Read};

    fn read_request(reader: &mut BufReader<std::net::TcpStream>) -> (String, Vec<u8>, bool) {
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        let mut content_length = 0;
        let mut chunked = false;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
            if let Some(value) = header
                .strip_prefix("content-length:")
                .or_else(|| header.strip_prefix("Content-Length:"))
            {
                content_length = value.trim().parse().unwrap();
            }
            if header
                .to_ascii_lowercase()
                .starts_with("transfer-encoding: chunked")
            {
                chunked = true;
            }
        }
        let body = if chunked {
            let mut body = Vec::new();
            loop {
                let mut size = String::new();
                reader.read_line(&mut size).unwrap();
                let size = usize::from_str_radix(size.trim(), 16).unwrap();
                if size == 0 {
                    loop {
                        let mut trailer = String::new();
                        reader.read_line(&mut trailer).unwrap();
                        if trailer == "\r\n" || trailer.is_empty() {
                            break;
                        }
                    }
                    break;
                }
                let start = body.len();
                body.resize(start + size, 0);
                reader.read_exact(&mut body[start..]).unwrap();
                let mut ending = [0; 2];
                reader.read_exact(&mut ending).unwrap();
                assert_eq!(&ending, b"\r\n");
            }
            body
        } else {
            let mut body = vec![0; content_length];
            reader.read_exact(&mut body).unwrap();
            body
        };
        (request_line, body, chunked)
    }

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for attempt in 0..6 {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let (request_line, body, chunked) = read_request(&mut reader);
            match attempt {
                0 | 1 => {
                    assert_eq!(request_line, "GET /retry HTTP/1.1\r\n");
                    assert!(body.is_empty());
                    if attempt == 0 {
                        drop(reader);
                        continue;
                    }
                }
                2..=5 => {
                    assert_eq!(request_line, "QUERY /retry HTTP/1.1\r\n");
                    assert_eq!(body, b"{\"q\":1}");
                    assert_eq!(chunked, attempt >= 4);
                    if attempt == 2 || attempt == 4 {
                        drop(reader);
                        continue;
                    }
                }
                _ => unreachable!(),
            }
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
            reader.get_mut().flush().unwrap();
            let mut tail = Vec::new();
            let _ = reader.read_to_end(&mut tail);
        }
    });

    let project = workspace("approved_std_http_retry");
    let home = workspace("approved_std_http_retry_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.retry.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPClient, HTTPHeaders, HTTPMethod, HTTPBody, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match HTTPClient.create(2) {{
        Error(_) => stdout.println("client creation failed");
        Ok(client) => {{
            mut empty: Array<Byte> = [];
            match URL.parse("http://127.0.0.1:{}/retry") {{
                Error(_) => stdout.println("URL parse failed");
                Ok(url) => {{
                    match client.request_with_retries(HTTPMethod.Get, url, empty, HTTPHeaders.create(), 1) {{
                        Error(error) => stdout.println(error.to_string());
                        Ok(response) => stdout.println(response.status_code());
                    }}
                    mut query_body: Array<Byte> = [123 as Byte, 34 as Byte, 113 as Byte, 34 as Byte, 58 as Byte, 49 as Byte, 125 as Byte];
                    mut query_headers = HTTPHeaders.create();
                    _ = query_headers.add("content-type", "application/query+json");
                    match client.request_with_retries(HTTPMethod.Query, url, query_body, query_headers, 1) {{
                        Error(error) => stdout.println(error.to_string());
                        Ok(response) => stdout.println(response.status_code());
                    }}
                    mut stream_headers = HTTPHeaders.create();
                    _ = stream_headers.add("content-type", "application/query+json");
                    match client.request_body_with_retries(HTTPMethod.Query, url, HTTPBody.Stream(stream_headers, (index: UInt64): Array<Byte> => match index as Int32 {{
                        0 => [123 as Byte, 34 as Byte, 113 as Byte];
                        1 => [34 as Byte, 58 as Byte, 49 as Byte, 125 as Byte];
                        _ => {{ mut done: Array<Byte> = Array(0); done; }};
                    }}), 1) {{
                        Error(error) => stdout.println(error.to_string());
                        Ok(response) => stdout.println(response.status_code());
                    }}
                    match client.request_with_retries(HTTPMethod.Post, url, empty, HTTPHeaders.create(), 1) {{
                        Error(error) => stdout.println(error.to_string());
                        Ok(_) => stdout.println("unsafe request sent");
                    }}
                }}
            }}
            _ = client.close();
        }}
    }}
}}"#,
            address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved retry client program");
    assert!(
        run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "200\n200\n200\nProtocol\n"
    );
    server.join().unwrap();
}

#[test]
fn bundled_std_http_client_reuses_authenticated_https_connection() {
    use std::sync::Arc;

    use std::io::{BufRead, BufReader, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let server_accepted = Arc::clone(&accepted);
    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let server_config = Arc::new(
        tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                    certificate.to_vec(),
                )],
                tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(private_key.to_vec())
                    .unwrap(),
            )
            .unwrap(),
    );
    let server = std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        server_accepted.fetch_add(1, Ordering::SeqCst);
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let tls = tokio_rustls::rustls::StreamOwned::new(
            tokio_rustls::rustls::ServerConnection::new(server_config).unwrap(),
            socket,
        );
        let mut reader = BufReader::new(tls);
        for _ in 0..2 {
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            assert_eq!(request_line, "GET /reuse HTTP/1.1\r\n");
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
            }
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .unwrap();
            reader.get_mut().flush().unwrap();
        }
    });

    let origin = format!("https://127.0.0.1:{port}");
    let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
    let root_literal = root
        .iter()
        .map(|byte| format!("{byte} as Byte"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        r#"import {{ HTTPClient, HTTPHeaders, HTTPMethod, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    mut roots: Array<Array<Byte>> = [[{root_literal}]];
    match HTTPClient.create_with_trust_roots(roots, 2) {{
        Error(_) => stdout.println("client creation failed");
        Ok(client) => {{
            mut empty: Array<Byte> = [];
            match URL.parse("{origin}/reuse") {{
                Error(_) => stdout.println("URL parse failed");
                Ok(url) => {{
                    match client.request(HTTPMethod.Get, url, empty, HTTPHeaders.create()) {{
                        Error(error) => stdout.println(error.to_string());
                        Ok(first) => stdout.println(first.status_code());
                    }}
                    match client.request(HTTPMethod.Get, url, empty, HTTPHeaders.create()) {{
                        Error(error) => stdout.println(error.to_string());
                        Ok(second) => stdout.println(second.status_code());
                    }}
                }}
            }}
            _ = client.close();
            stdout.println("client closed");
        }}
    }}
}}"#
    );

    let project = workspace("approved_std_http_https_client");
    let home = workspace("approved_std_http_https_client_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.https.client.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved HTTPS pooled client");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "200\n200\nclient closed\n"
    );
    assert_eq!(accepted.load(Ordering::SeqCst), 1);
    server.join().unwrap();
}

#[test]
fn bundled_std_http_client_reuses_authenticated_http2_connection() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(AtomicUsize::new(0));
    let overlapped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server_accepted = Arc::clone(&accepted);
    let server_requests = Arc::clone(&requests);
    let server_overlapped = Arc::clone(&overlapped);
    let expected_authority = format!("127.0.0.1:{port}");
    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let mut server_config = tokio_rustls::rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                certificate.to_vec(),
            )],
            tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(private_key.to_vec()).unwrap(),
        )
        .unwrap();
    server_config.alpn_protocols = vec![b"h2".to_vec()];
    let server = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                let (socket, _) = listener.accept().await.unwrap();
                server_accepted.fetch_add(1, Ordering::SeqCst);
                let tls = tokio_rustls::TlsAcceptor::from(Arc::new(server_config))
                    .accept(socket)
                    .await
                    .unwrap();
                assert_eq!(tls.get_ref().1.alpn_protocol(), Some(b"h2".as_slice()));
                let arrivals = tokio::sync::watch::channel(0usize).0;
                let first_arrival = Arc::new(std::sync::Mutex::new(None));
                let service = hyper::service::service_fn(
                    move |request: hyper::Request<hyper::body::Incoming>| {
                        let requests = Arc::clone(&server_requests);
                        let arrivals = arrivals.clone();
                        let first_arrival = Arc::clone(&first_arrival);
                        let overlapped = Arc::clone(&server_overlapped);
                        let expected_authority = expected_authority.clone();
                        async move {
                            assert_eq!(request.version(), hyper::Version::HTTP_2);
                            assert_eq!(
                                request
                                    .headers()
                                    .get(hyper::header::HOST)
                                    .and_then(|value| value.to_str().ok()),
                                Some(expected_authority.as_str()),
                                "HTTP/2 :authority must match the request host"
                            );
                            assert_eq!(request.uri().path(), "/reuse");
                            assert_eq!(request.method(), "QUERY");
                            assert_eq!(
                                request
                                    .headers()
                                    .get("user-agent")
                                    .unwrap()
                                    .to_str()
                                    .unwrap(),
                                format!("Zirk-http-client/{}", env!("CARGO_PKG_VERSION")).as_str()
                            );
                            assert_eq!(
                                request.headers().get("content-type").unwrap(),
                                "application/query+json"
                            );
                            requests.fetch_add(1, Ordering::SeqCst);
                            let body = http_body_util::BodyExt::collect(request.into_body())
                                .await
                                .unwrap()
                                .to_bytes();
                            assert_eq!(body.as_ref(), b"h2-stream-body");
                            let arrived_at = std::time::Instant::now();
                            let first = {
                                let mut first = first_arrival.lock().unwrap();
                                *first.get_or_insert(arrived_at)
                            };
                            let mut receiver = arrivals.subscribe();
                            arrivals.send_modify(|count| *count += 1);
                            let both_arrived =
                                tokio::time::timeout(std::time::Duration::from_secs(2), async {
                                    loop {
                                        if *receiver.borrow_and_update() >= 2 {
                                            break;
                                        }
                                        if receiver.changed().await.is_err() {
                                            break;
                                        }
                                    }
                                })
                                .await
                                .is_ok();
                            if both_arrived
                                && arrived_at.duration_since(first)
                                    < std::time::Duration::from_secs(1)
                            {
                                overlapped.store(true, Ordering::SeqCst);
                            }
                            Ok::<_, std::convert::Infallible>(hyper::Response::new(
                                http_body_util::Full::new(bytes::Bytes::from_static(b"ok")),
                            ))
                        }
                    },
                );
                let _ =
                    hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                        .serve_connection(hyper_util::rt::TokioIo::new(tls), service)
                        .await;
            });
    });

    let origin = format!("https://127.0.0.1:{port}");
    let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
    let root_literal = root
        .iter()
        .map(|byte| format!("{byte} as Byte"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        r#"import {{ HTTPClient, HTTPClientOptions, HTTPProtocolPreference, HTTPHeaders, HTTPMethod, HTTPBody, HTTPResponse, HTTPError, URL }} from std.http;
import {{ stdout }} from std.io;
fn send(client: HTTPClient, url: URL): Result<HTTPResponse, HTTPError> {{
    mut headers = HTTPHeaders.create();
    _ = headers.add("content-type", "application/query+json");
    return client.request_body(HTTPMethod.Query, url, HTTPBody.Stream(headers, (index: UInt64): Array<Byte> => match index as Int32 {{
        0 => [104 as Byte, 50 as Byte, 45 as Byte, 115 as Byte, 116 as Byte, 114 as Byte, 101 as Byte, 97 as Byte, 109 as Byte];
        1 => [45 as Byte, 98 as Byte, 111 as Byte, 100 as Byte, 121 as Byte];
        _ => {{ mut done: Array<Byte> = Array(0); done; }};
    }}));
}}
fn main(): Void {{
    mut roots: Array<Array<Byte>> = [[{root_literal}]];
    match HTTPClientOptions.create_with_protocol(HTTPProtocolPreference.HTTP2, max_origins: 2) {{
        Error(_) => stdout.println("options creation failed");
        Ok(options) => match HTTPClient.create_with_options_and_trust_roots(options, roots) {{
        Error(_) => stdout.println("client creation failed");
        Ok(client) => {{
            match URL.parse("{origin}/reuse") {{
                Error(_) => stdout.println("URL parse failed");
                Ok(url) => {{
                    concurrent {{
                        inmut first: Result<HTTPResponse, HTTPError> = send(client, url);
                        inmut second: Result<HTTPResponse, HTTPError> = send(client, url);
                    }}
                    match first {{ Error(error) => stdout.println(error.to_string()); Ok(response) => {{ stdout.println(response.status_code()); stdout.println(response.protocol().to_string()); }} }}
                    match second {{ Error(error) => stdout.println(error.to_string()); Ok(response) => {{ stdout.println(response.status_code()); stdout.println(response.protocol().to_string()); }} }}
                }}
            }}
            _ = client.close();
            stdout.println("client closed");
        }}
        }}
    }}
}}"#
    );
    let project = workspace("approved_std_http_https_h2_client");
    let home = workspace("approved_std_http_https_h2_client_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.https.h2.client.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();
    seed_exact_test_consent(&project, &home);
    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved HTTP/2 pooled client");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "200\nHTTP2\n200\nHTTP2\nclient closed\n"
    );
    server.join().unwrap();
    assert_eq!(accepted.load(Ordering::SeqCst), 1);
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    assert!(
        overlapped.load(Ordering::SeqCst),
        "HTTP/2 upload streams were serialized"
    );
}

#[test]
fn bundled_std_http_explicit_cache_reuses_get_and_revalidates_query() {
    use std::io::{BufRead, BufReader, Read};
    use std::time::{Duration, Instant};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for (expected_method, expected_body, revalidate, expected_language) in [
            ("GET", &b""[..], false, None),
            ("QUERY", &b"{}"[..], false, Some("en")),
            ("QUERY", &b"{}"[..], false, Some("fr")),
            ("QUERY", &b"{\"x\":1}"[..], false, None),
            ("QUERY", &b"{}"[..], true, Some("en")),
            ("POST", &b"write"[..], false, None),
            ("GET", &b""[..], false, None),
            ("POST_STREAM", &b"stream"[..], false, None),
            ("GET", &b""[..], false, None),
        ] {
            // Permission approval and compiler startup can take several
            // seconds under emulation; the socket is bound before either runs.
            let deadline = Instant::now() + STARTUP_TIMEOUT;
            let (stream, _) = loop {
                match listener.accept() {
                    Ok(accepted) => break accepted,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "timed out waiting for {expected_method}"
                        );
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("HTTP fixture accept failed: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let wire_method = if expected_method == "POST_STREAM" {
                "POST"
            } else {
                expected_method
            };
            assert_eq!(line, format!("{wire_method} / HTTP/1.1\r\n"));
            let mut length = 0;
            let mut content_type = false;
            let mut content_language = None;
            let mut if_none_match = false;
            let mut chunked = false;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
                let lower = header.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                chunked |= lower.starts_with("transfer-encoding: chunked");
                content_type |= lower == "content-type: application/query+json\r\n";
                if let Some(value) = lower.strip_prefix("content-language:") {
                    content_language = Some(value.trim().to_owned());
                }
                if_none_match |= lower == "if-none-match: \"query-v1\"\r\n";
            }
            assert_eq!(content_language.as_deref(), expected_language);
            if expected_method == "POST_STREAM" {
                assert!(chunked);
            } else {
                assert_eq!(length, expected_body.len());
            }
            if expected_method == "QUERY" {
                assert!(content_type);
            }
            assert_eq!(if_none_match, revalidate);
            let body = if expected_method == "POST_STREAM" {
                let mut body = Vec::new();
                loop {
                    let mut size = String::new();
                    reader.read_line(&mut size).unwrap();
                    let size = usize::from_str_radix(size.trim(), 16).unwrap();
                    if size == 0 {
                        let mut trailer = String::new();
                        reader.read_line(&mut trailer).unwrap();
                        assert_eq!(trailer, "\r\n");
                        break;
                    }
                    let start = body.len();
                    body.resize(start + size, 0);
                    reader.read_exact(&mut body[start..]).unwrap();
                    let mut crlf = [0; 2];
                    reader.read_exact(&mut crlf).unwrap();
                    assert_eq!(&crlf, b"\r\n");
                }
                body
            } else {
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                body
            };
            assert_eq!(body, expected_body);
            if revalidate {
                reader.into_inner().write_all(
                    b"HTTP/1.1 304 Not Modified\r\nCache-Control: max-age=60\r\nETag: \"query-v1\"\r\nConnection: close\r\n\r\n",
                ).unwrap();
            } else if expected_method == "GET" {
                reader.get_mut().write_all(
                    b"HTTP/1.1 200 OK\r\nDate: Thu, 01 Jan 2099 00:00:00 GMT\r\nExpires: Thu, 01 Jan 2099 00:01:00 GMT\r\nETag: \"get-v1\"\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                ).unwrap();
            } else {
                reader.into_inner().write_all(
                    b"HTTP/1.1 200 OK\r\nCache-Control: max-age=60\r\nETag: \"query-v1\"\r\nVary: Content-Type\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                ).unwrap();
            }
        }
    });

    let project = workspace("approved_std_http_get_cached");
    let home = workspace("approved_std_http_get_cached_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"http.cache.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    ).unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ HTTP, HTTPHeaders, HTTPMethod, URL }} from std.http;\nimport {{ stdout }} from std.io;\nfn main(): Void {{\nmatch URL.parse(\"http://127.0.0.1:{}/\") {{\nOk(url) => {{\nmatch HTTP.get_cached(url) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}\nmatch HTTP.get_cached(url) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}\nmut headers = HTTPHeaders.create(); _ = headers.add(\"content-type\", \"application/query+json\"); _ = headers.add(\"content-language\", \"en\");\nmut payload: Array<Byte> = [123 as Byte, 125 as Byte];\nmatch HTTP.request_cached(HTTPMethod.Query, url, payload, headers) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}\nmut french_headers = HTTPHeaders.create(); _ = french_headers.add(\"content-type\", \"application/query+json\"); _ = french_headers.add(\"content-language\", \"fr\");\nmatch HTTP.request_cached(HTTPMethod.Query, url, payload, french_headers) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}\nmut other_query: Array<Byte> = [123 as Byte, 34 as Byte, 120 as Byte, 34 as Byte, 58 as Byte, 49 as Byte, 125 as Byte];\nmut other_query_headers = HTTPHeaders.create(); _ = other_query_headers.add(\"content-type\", \"application/query+json\");\nmatch HTTP.request_cached(HTTPMethod.Query, url, other_query, other_query_headers) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}\nmut validate_headers = HTTPHeaders.create(); _ = validate_headers.add(\"content-type\", \"application/query+json\"); _ = validate_headers.add(\"content-language\", \"en\"); _ = validate_headers.add(\"cache-control\", \"no-cache\");\nmatch HTTP.request_cached(HTTPMethod.Query, url, payload, validate_headers) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}\n\nmut write_bytes: Array<Byte> = [119 as Byte, 114 as Byte, 105 as Byte, 116 as Byte, 101 as Byte];\nmatch HTTP.request(HTTPMethod.Post, url, write_bytes, HTTPHeaders.create()) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}\nmatch HTTP.get_cached(url) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}\nmut upload_headers = HTTPHeaders.create(); _ = upload_headers.add(\"content-type\", \"application/octet-stream\");\nmatch HTTP.post_stream(url, upload_headers, (index: UInt64): Array<Byte> => match index as Int32 {{ 0 => [115 as Byte, 116 as Byte, 114 as Byte, 101 as Byte, 97 as Byte, 109 as Byte]; _ => {{ mut empty: Array<Byte> = Array(0); empty; }}; }}) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}\nmatch HTTP.get_cached(url) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}\nmut offline_body: Array<Byte> = [];\nmut offline_headers = HTTPHeaders.create(); _ = offline_headers.add(\"cache-control\", \"only-if-cached\");\nmatch URL.resolve(url, \"offline-only\") {{ Ok(offline_url) => match HTTP.request_cached(HTTPMethod.Get, offline_url, offline_body, offline_headers) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }} Error(_) => stdout.println(\"offline URL failed\"); }}\n}}\nError(_) => stdout.println(\"invalid URL\");\n}}\n}}",
            address.port()
        ),
    ).unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run explicitly cached HTTP client");
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "200\n200\n200\n200\n200\n200\n200\n200\n200\n200\n504\n",
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    server.join().unwrap();
}

#[test]
fn bundled_std_http_get_fails_closed_without_a_network_approval() {
    let project = workspace("unapproved_std_http_get");
    let home = workspace("unapproved_std_http_get_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.http.denied.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nsource \"src\";\nrequires { network.connect; network.listen; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        "import { HTTP, HTTPServer, URL } from std.http;\n\
         import { stdout } from std.io;\n\
         \n\
             match URL.parse(\"ftp://127.0.0.1/\") {\n\
                 Ok(_) => stdout.println(\"unexpected URL success\");\n\
                 Error(_) => stdout.println(\"invalid URL\");\n\
             }\n\
             match URL.parse(\"http://127.0.0.1:1/\") {\n\
                 Ok(url) => match HTTP.get(url) {\n\
                     Ok(_) => stdout.println(\"unexpected success\");\n\
                     Error(_) => stdout.println(\"denied\");\n\
                 }\n\
                 Error(_) => stdout.println(\"invalid URL\");\n\
             }\n\
             match HTTPServer.bind(\"tcp://127.0.0.1:1\") {\n\
                 Ok(_) => stdout.println(\"unexpected listen success\");\n\
                 Error(error) => stdout.println(error.to_string());\n\
             }\n\
         ",
    )
    .unwrap();

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run unapproved std.http GET program");
    assert!(
        run.status.success(),
        "status: {}\nstdout: {}\nstderr: {}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "invalid URL\ndenied\nPermissionDenied\n"
    );
}

#[test]
fn bundled_std_http_query_and_text_post_use_exact_grant_and_media_contracts() {
    use std::io::{BufRead, BufReader, Read};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for (method, target, content_type, expected_body, status) in [
            ("GET", "/redirect", "-", &b""[..], 302),
            ("GET", "/results", "-", &b""[..], 200),
            ("GET", "/external", "-", &b""[..], 302),
            (
                "QUERY",
                "/query-external",
                "application/json",
                &b"true"[..],
                302,
            ),
            ("GET", "/multiple-location", "-", &b""[..], 302),
            (
                "QUERY",
                "/query-multiple-location",
                "application/json",
                &b"true"[..],
                302,
            ),
            ("GET", "/missing-location", "-", &b""[..], 302),
            (
                "QUERY",
                "/query-missing-location",
                "application/json",
                &b"true"[..],
                302,
            ),
            ("GET", "/loop", "-", &b""[..], 302),
            ("GET", "/loop", "-", &b""[..], 302),
            ("QUERY", "/indirect", "application/json", &b"true"[..], 303),
            ("GET", "/results", "-", &b""[..], 200),
            (
                "QUERY",
                "/preserve-301",
                "application/json",
                &b"true"[..],
                301,
            ),
            ("QUERY", "/preserved", "application/json", &b"true"[..], 200),
            (
                "QUERY",
                "/preserve-302",
                "application/json",
                &b"true"[..],
                302,
            ),
            ("QUERY", "/preserved", "application/json", &b"true"[..], 200),
            ("QUERY", "/preserve", "application/json", &b"true"[..], 307),
            ("QUERY", "/preserved", "application/json", &b"true"[..], 200),
            (
                "QUERY",
                "/preserve-308",
                "application/json",
                &b"true"[..],
                308,
            ),
            ("QUERY", "/preserved", "application/json", &b"true"[..], 200),
            ("QUERY", "/", "application/sql", &b"select 1"[..], 200),
            ("POST", "/", "text/plain; charset=utf-8", &b"hello"[..], 200),
            (
                "POST",
                "/",
                "text/plain; charset=utf-8",
                &b"body-api"[..],
                200,
            ),
            (
                "PUT",
                "/",
                "text/plain; charset=utf-8",
                &b"generic-body"[..],
                200,
            ),
            (
                "POST",
                "/",
                "application/octet-stream",
                &[0, 255, 65][..],
                200,
            ),
        ] {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, format!("{method} {target} HTTP/1.1\r\n"));
            let mut length = 0usize;
            let mut has_expected_type = content_type == "-";
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
                let normalized = header.to_ascii_lowercase();
                if let Some(value) = normalized.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if content_type != "-" {
                    has_expected_type |=
                        normalized.starts_with(&format!("content-type: {content_type}"));
                }
            }
            assert!(has_expected_type);
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            assert_eq!(body, expected_body);
            let mut stream = reader.into_inner();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if target == "/multiple-location" || target == "/query-multiple-location" {
                    stream
                        .write_all(
                            b"HTTP/1.1 302 Redirect\r\nLocation: /results\r\nLocation: /private\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .unwrap();
                    continue;
                }
                if target == "/missing-location" || target == "/query-missing-location" {
                    stream
                        .write_all(
                            b"HTTP/1.1 302 Redirect\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .unwrap();
                    continue;
                }
                let location = if target == "/external" || target == "/query-external" {
                    "http://127.0.0.1:1/private"
                } else if target == "/loop" {
                    "/loop"
                } else if target.starts_with("/preserve") {
                    "/preserved"
                } else {
                    "/results"
                };
                write!(
                    stream,
                    "HTTP/1.1 {status} Redirect\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            } else {
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .unwrap();
            }
        }
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "PATCH /custom HTTP/1.1\r\n");
        let mut length = 0usize;
        let mut custom_header_seen = false;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
            let normalized = header.to_ascii_lowercase();
            if let Some(value) = normalized.strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
            if normalized == "x-request: generic\r\n" {
                custom_header_seen = true;
            }
        }
        assert!(custom_header_seen);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        assert_eq!(body, b"patch-body");
        reader
            .into_inner()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .unwrap();
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "M-SEARCH /extension HTTP/1.1\r\n");
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
        }
        reader
            .into_inner()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .unwrap();
    });

    let project = workspace("approved_std_http_query");
    let home = workspace("approved_std_http_query_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
        "project \"std.http.query.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    ).unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ HTTP, HTTPBody, HTTPHeaders, HTTPMethod, URL }} from std.http;\nimport {{ stdout }} from std.io;\nfn main(): Void {{\nmatch URL.parse(\"http://127.0.0.1:{}\") {{\nOk(url) => {{\nmatch URL.resolve(url, \"redirect\") {{ Ok(start) => match HTTP.get_following(start) {{ Ok(response) => stdout.println(response.status_code()); Error(_) => stdout.println(\"same-origin redirect failed\"); }} Error(_) => stdout.println(\"redirect URL resolve failed\"); }}\nmatch URL.resolve(url, \"external\") {{ Ok(start) => match HTTP.get_following(start, 1) {{ Ok(_) => stdout.println(\"external redirect unexpectedly allowed\"); Error(error) => stdout.println(error.to_string()); }} Error(_) => stdout.println(\"external URL resolve failed\"); }}\nmatch URL.resolve(url, \"query-external\") {{ Ok(start) => match HTTP.query_following(start, \"true\", 1) {{ Ok(_) => stdout.println(\"external QUERY redirect unexpectedly allowed\"); Error(error) => stdout.println(error.to_string()); }} Error(_) => stdout.println(\"external QUERY URL resolve failed\"); }}\nmatch URL.resolve(url, \"multiple-location\") {{ Ok(start) => match HTTP.get_following(start, 1) {{ Ok(_) => stdout.println(\"ambiguous GET redirect followed\"); Error(error) => stdout.println(error.to_string()); }} Error(_) => stdout.println(\"multiple Location URL resolve failed\"); }}\nmatch URL.resolve(url, \"query-multiple-location\") {{ Ok(start) => match HTTP.query_following(start, \"true\", 1) {{ Ok(_) => stdout.println(\"ambiguous QUERY redirect followed\"); Error(error) => stdout.println(error.to_string()); }} Error(_) => stdout.println(\"multiple QUERY Location URL resolve failed\"); }}\nmatch URL.resolve(url, \"missing-location\") {{ Ok(start) => match HTTP.get_following(start, 1) {{ Ok(_) => stdout.println(\"GET redirect without Location followed\"); Error(error) => stdout.println(error.to_string()); }} Error(_) => stdout.println(\"missing Location URL resolve failed\"); }}\nmatch URL.resolve(url, \"query-missing-location\") {{ Ok(start) => match HTTP.query_following(start, \"true\", 1) {{ Ok(_) => stdout.println(\"QUERY redirect without Location followed\"); Error(error) => stdout.println(error.to_string()); }} Error(_) => stdout.println(\"missing QUERY Location URL resolve failed\"); }}\nmatch URL.resolve(url, \"loop\") {{ Ok(start) => match HTTP.get_following(start, 1) {{ Ok(_) => stdout.println(\"redirect limit ignored\"); Error(error) => stdout.println(error.to_string()); }} Error(_) => stdout.println(\"loop URL resolve failed\"); }}\nmatch HTTP.get_following(url, 21) {{ Ok(_) => stdout.println(\"redirect bound ignored\"); Error(error) => stdout.println(error.to_string()); }}\nmatch HTTP.query_following(url, \"true\", 21) {{ Ok(_) => stdout.println(\"QUERY redirect bound ignored\"); Error(error) => stdout.println(error.to_string()); }}\nmatch HTTP.query_with_content_type(url, \"x\", \"invalid media type\") {{ Ok(_) => stdout.println(\"invalid media type accepted\"); Error(_) => stdout.println(\"invalid query media rejected\"); }}\nmatch URL.resolve(url, \"indirect\") {{ Ok(query_url) => match HTTP.query_following(query_url, \"true\") {{ Ok(response) => stdout.println(response.status_code()); Error(_) => stdout.println(\"indirect QUERY result failed\"); }} Error(_) => stdout.println(\"query URL resolve failed\"); }}\nmatch URL.resolve(url, \"preserve-301\") {{ Ok(query_url) => match HTTP.query_following_with_content_type(query_url, \"true\", \"application/json\", 1) {{ Ok(response) => stdout.println(response.status_code()); Error(_) => stdout.println(\"301 QUERY redirect did not preserve content\"); }} Error(_) => stdout.println(\"301 QUERY URL resolve failed\"); }}\nmatch URL.resolve(url, \"preserve-302\") {{ Ok(query_url) => match HTTP.query_following_with_content_type(query_url, \"true\", \"application/json\", 1) {{ Ok(response) => stdout.println(response.status_code()); Error(_) => stdout.println(\"302 QUERY redirect did not preserve content\"); }} Error(_) => stdout.println(\"302 QUERY URL resolve failed\"); }}\nmatch URL.resolve(url, \"preserve\") {{ Ok(query_url) => match HTTP.query_following_with_content_type(query_url, \"true\", \"application/json\", 1) {{ Ok(response) => stdout.println(response.status_code()); Error(_) => stdout.println(\"QUERY redirect did not preserve content\"); }} Error(_) => stdout.println(\"preserved QUERY URL resolve failed\"); }}\nmatch URL.resolve(url, \"preserve-308\") {{ Ok(query_url) => match HTTP.query_following_with_content_type(query_url, \"true\", \"application/json\", 1) {{ Ok(response) => stdout.println(response.status_code()); Error(_) => stdout.println(\"308 QUERY redirect did not preserve content\"); }} Error(_) => stdout.println(\"308 QUERY URL resolve failed\"); }}\nmatch HTTP.query_with_content_type(url, \"select 1\", \"application/sql\") {{ Ok(response) => stdout.println(response.status_code()); Error(_) => stdout.println(\"typed query failed\"); }}\nmatch HTTP.post(url, \"hello\") {{ Ok(response) => stdout.println(response.status_code()); Error(_) => stdout.println(\"post failed\"); }}\nmatch HTTP.post_body(url, HTTPBody.Text(\"body-api\")) {{ Ok(response) => stdout.println(response.status_code()); Error(_) => stdout.println(\"body variant post failed\"); }}\nmatch HTTP.request_body(HTTPMethod.Put, url, HTTPBody.Text(\"generic-body\")) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }}\ninmut payload: Array<Byte> = [0, 255, 65];\nmatch HTTP.post_body(url, HTTPBody.Bytes(payload)) {{ Ok(response) => stdout.println(response.status_code()); Error(_) => stdout.println(\"byte post failed\"); }}\nmatch URL.resolve(url, \"custom\") {{ Ok(target) => {{ mut headers = HTTPHeaders.create(); _ = headers.add(\"x-request\", \"generic\"); mut bytes: Array<Byte> = [112 as Byte, 97 as Byte, 116 as Byte, 99 as Byte, 104 as Byte, 45 as Byte, 98 as Byte, 111 as Byte, 100 as Byte, 121 as Byte]; match HTTP.request(HTTPMethod.Patch, target, bytes, headers) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }} }} Error(_) => stdout.println(\"custom URL resolve failed\"); }}\ninmut empty_body: Array<Byte> = [];\nmatch HTTP.request_named(\"bad method\", url, empty_body, HTTPHeaders.create()) {{ Ok(_) => stdout.println(\"invalid extension method accepted\"); Error(_) => stdout.println(\"invalid extension method rejected\"); }}\nmatch URL.resolve(url, \"extension\") {{ Ok(target) => match HTTP.request_named(\"M-SEARCH\", target, empty_body, HTTPHeaders.create()) {{ Ok(response) => stdout.println(response.status_code()); Error(error) => stdout.println(error.to_string()); }} Error(_) => stdout.println(\"extension URL resolve failed\"); }}\n}}\nError(_) => stdout.println(\"invalid URL\");\n}}\n}}",

            address.port()
        ),
    ).unwrap();

    seed_exact_test_consent(&project, &home);
    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "200\nPermissionDenied\nPermissionDenied\nProtocol\nProtocol\nProtocol\nProtocol\nRedirectLimit\nRedirectLimit\nRedirectLimit\ninvalid query media rejected\n200\n200\n200\n200\n200\n200\n200\n200\n200\n200\n200\ninvalid extension method rejected\n200\n",
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    server.join().unwrap();
}
#[test]
fn bundled_std_net_ip_address_parser_canonicalizes_literals_without_dns() {
    let output = crate_of(
        "standard_net_ip_address_parse",
        &[(
            "main.zrk",
            "import { IPAddress } from std.net::address;\n\
             import { stdout } from std.io;\n\
             fn main(): Void {\n\
                 match IPAddress.parse(\"2001:0db8:0:0:0:0:0:1\") {\n\
                     Ok(address) => stdout.println(address.as_string());\n\
                     Error(_) => stdout.println(\"valid address rejected\");\n\
                 };\n\
                 match IPAddress.parse(\"localhost\") {\n\
                     Ok(_) => stdout.println(\"host name accepted\");\n\
                     Error(_) => stdout.println(\"host name rejected\");\n\
                 };\n\
                 match IPAddress.parse(\"fe80::1%en0\") {\n\
                     Ok(_) => stdout.println(\"scoped IPv6 address accepted\");\n\
                     Error(_) => stdout.println(\"scoped IPv6 address rejected\");\n\
                 };\n\
             }",
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "2001:db8::1\nhost name rejected\nscoped IPv6 address rejected\n"
    );
}

#[test]
fn bundled_std_net_socket_address_formats_ipv4_and_ipv6_origins() {
    let output = crate_of(
        "standard_net_socket_address",
        &[(
            "main.zrk",
            "import { SocketAddress } from std.net::address;\n\
             import { stdout } from std.io;\n\
             fn main(): Void {\n\
                 match SocketAddress.parse(\"127.0.0.1\", 8080) {\n\
                     Ok(address) => stdout.println(address.as_tcp_origin());\n\
                     Error(_) => stdout.println(\"valid IPv4 socket address rejected\");\n\
                 };\n\
                 match SocketAddress.parse(\"2001:db8::1\", 443) {\n\
                     Ok(address) => stdout.println(address.as_tcp_origin());\n\
                     Error(_) => stdout.println(\"valid IPv6 socket address rejected\");\n\
                 };\n\
                 match SocketAddress.parse(\"localhost\", 80) {\n\
                     Ok(_) => stdout.println(\"host name accepted as an IP literal\");\n\
                     Error(_) => stdout.println(\"host name rejected\");\n\
                 };\n\
                 match SocketAddress.parse(\"127.0.0.1\", 0) {\n\
                     Ok(_) => stdout.println(\"zero port accepted\");\n\
                     Error(_) => stdout.println(\"zero port rejected\");\n\
                 };\n\
                 match SocketAddress.parse(\"fe80::1%en0\", 443) {\n\
                     Ok(_) => stdout.println(\"scoped IPv6 socket address accepted\");\n\
                     Error(_) => stdout.println(\"scoped IPv6 socket address rejected\");\n\
                 };\n\
             }",
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "tcp://127.0.0.1:8080\ntcp://[2001:db8::1]:443\nhost name rejected\nzero port rejected\nscoped IPv6 socket address rejected\n"
    );
}

#[test]
fn bundled_std_net_host_port_address_normalizes_idna_without_dns() {
    let output = crate_of(
        "standard_net_host_port_address",
        &[(
            "main.zrk",
            "import { HostPortAddress } from std.net::address;\n\
             import { TCPError, TCPStream } from std.net::tcp;\n\
             import { stdout } from std.io;\n\
             fn connect_host(address: HostPortAddress): Result<TCPStream, TCPError> {\n\
                 return TCPStream.connect_to_host(address);\n\
             }\n\
             fn main(): Void {\n\
                 match HostPortAddress.parse(\"Exämple.com\", 443) {\n\
                     Ok(address) => stdout.println(address.as_tcp_origin());\n\
                     Error(_) => stdout.println(\"valid hostname rejected\");\n\
                 };\n\
                 match HostPortAddress.parse(\"2001:0db8::1\", 443) {\n\
                     Ok(address) => stdout.println(address.as_tcp_origin());\n\
                     Error(_) => stdout.println(\"valid IPv6 host rejected\");\n\
                 };\n\
                 match HostPortAddress.parse(\"bad..example\", 80) {\n\
                     Ok(_) => stdout.println(\"invalid hostname accepted\");\n\
                     Error(_) => stdout.println(\"invalid hostname rejected\");\n\
                 };\n\
                 match HostPortAddress.parse(\"example.com\", 0) {\n\
                     Ok(_) => stdout.println(\"zero port accepted\");\n\
                     Error(_) => stdout.println(\"zero port rejected\");\n\
                 };\n\
                 match HostPortAddress.parse(\"localhost\", 80) {\n\
                     Ok(address) => match TCPStream.connect_to_host(address) {\n\
                         Ok(_) => stdout.println(\"unapproved host connected\");\n\
                         Error(error) => stdout.println(error);\n\
                     };\n\
                     Error(error) => stdout.println(error);\n\
                 };\n\
                 match HostPortAddress.parse(\"fe80::1%en0\", 443) {\n\
                     Ok(_) => stdout.println(\"scoped IPv6 host accepted\");\n\
                     Error(_) => stdout.println(\"scoped IPv6 host rejected\");\n\
                 };\n\
             }",
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "tcp://xn--exmple-cua.com:443\ntcp://[2001:db8::1]:443\ninvalid hostname rejected\nzero port rejected\nPermissionDenied\nscoped IPv6 host rejected\n"
    );
}

#[test]
fn bundled_std_net_tls_connect_fails_closed_without_network_approval() {
    let source = r#"import { TLSError, TLSStream } from std.net::tls;
import { stdout } from std.io;
fn connect(): Result<TLSStream, TLSError> {
    return TLSStream.connect_with_trust_roots(
        "https://127.0.0.1:443",
        [[1 as Byte]],
        false,
    );
}
fn main(): Void {
    match connect() {
        Ok(_) => stdout.println("unexpected connection");
        Error(_) => stdout.println("permission denied");
    };
}"#;
    let output = crate_of("standard_net_tls_denied", &[("main.zrk", source)]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "permission denied\n");
}

#[test]
fn bundled_std_net_tls_alpn_api_fails_closed_without_network_approval() {
    let source = r#"import { TLSError, TLSStream } from std.net::tls;
import { stdout } from std.io;
fn main(): Void {
    mut empty: Array<String> = [];
    match TLSStream.connect_with_alpn("https://127.0.0.1:443", empty) {
        Ok(_) => stdout.println("unexpected empty ALPN connection");
        Error(error) => stdout.println(error.to_string());
    };
    mut protocols: Array<String> = ["h2", "http/1.1"];
    match TLSStream.connect_with_alpn("https://127.0.0.1:443", protocols) {
        Ok(_) => stdout.println("unexpected connection");
        Error(error) => stdout.println(error.to_string());
    };
    mut system_roots: Array<Array<Byte>> = [];
    mut http_protocols: Array<String> = ["h2", "http/1.1"];
    match TLSStream.connect_with_options(
        "https://127.0.0.1:443", system_roots, true, http_protocols,
    ) {
        Ok(_) => stdout.println("unexpected configured connection");
        Error(error) => stdout.println(error.to_string());
    };
}"#;
    let output = crate_of("standard_net_tls_alpn_denied", &[("main.zrk", source)]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "InvalidConfiguration\nPermissionDenied\nPermissionDenied\n"
    );
}

#[test]
fn bundled_std_net_tls_client_completes_approved_trusted_public_api_handshake() {
    use std::io::Read;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let origin = format!("https://127.0.0.1:{}", address.port());
    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let mut server_config = std::sync::Arc::new(
        tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                    certificate.to_vec(),
                )],
                tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(private_key.to_vec())
                    .unwrap(),
            )
            .unwrap(),
    );
    std::sync::Arc::get_mut(&mut server_config)
        .unwrap()
        .alpn_protocols = vec![b"zirktest/1".to_vec()];
    let server = std::thread::spawn(move || -> Result<(), String> {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let (socket, _) = loop {
            match listener.accept() {
                Ok(connection) => break connection,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => return Err(format!("TLS client did not connect: {error}")),
            }
        };
        socket
            .set_nonblocking(false)
            .map_err(|error| error.to_string())?;
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        let connection = tokio_rustls::rustls::ServerConnection::new(server_config)
            .map_err(|error| error.to_string())?;
        let mut tls = tokio_rustls::rustls::StreamOwned::new(connection, socket);
        let mut request = [0; 4];
        tls.read_exact(&mut request)
            .map_err(|error| error.to_string())?;
        if &request != b"ping" {
            return Err(format!("unexpected TLS request: {request:?}"));
        }
        tls.write_all(b"pong").map_err(|error| error.to_string())
    });

    let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
    let root_literal = root
        .iter()
        .map(|byte| format!("{byte} as Byte"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        r#"import {{ TLSNegotiatedALPN, TLSReadResult, TLSError, TLSStream }} from std.net::tls;
import {{ stdout }} from std.io;
fn read(stream: TLSStream): TLSReadResult<Array<Byte>> {{ return stream.read(4); }}
fn tls_write(stream: TLSStream, bytes: Array<Byte>): Result<Void, TLSError> {{ return stream.write_all(bytes); }}
fn main(): Void {{
    mut roots: Array<Array<Byte>> = [[{root_literal}]];
    mut protocols: Array<String> = ["zirktest/1"];
    match TLSStream.connect_with_options("{origin}", roots, false, protocols) {{
        Error(_) => stdout.println("TLS connect failed");
        Ok(stream) => {{
            match stream.negotiated_alpn() {{
                Ok(state) => match state {{
                    TLSNegotiatedALPN.NotNegotiated => stdout.println("missing ALPN");
                    TLSNegotiatedALPN.Negotiated(value) => stdout.println(value);
                }};
                Error(_) => stdout.println("ALPN query failed");
            }};
            mut request: Array<Byte> = [112 as Byte, 105 as Byte, 110 as Byte, 103 as Byte];
            _ = tls_write(stream, request);
            match read(stream) {{
                TLSReadResult.Value(_) => stdout.println("authenticated TLS exchange");
                _ => stdout.println("TLS read failed");
            }}
        }}
    }}
}}"#,
        origin = origin,
    );

    let project = workspace("approved_std_net_tls_client");
    let home = workspace("approved_std_net_tls_client_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.net.tls.client.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved Zirk TLS client");
    let server_result = server.join().expect("TLS fixture should not panic");
    assert!(
        server_result.is_ok(),
        "{server_result:?}; client stdout: {}; stderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        run.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "zirktest/1\nauthenticated TLS exchange\n"
    );
}

#[test]
fn bundled_std_net_tcp_upgrades_the_same_authorized_socket_to_tls() {
    use std::io::Read;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let tcp_origin = format!("tcp://127.0.0.1:{}", address.port());
    let https_origin = format!("https://127.0.0.1:{}", address.port());
    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let mut server_config = std::sync::Arc::new(
        tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                    certificate.to_vec(),
                )],
                tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(private_key.to_vec())
                    .unwrap(),
            )
            .unwrap(),
    );
    std::sync::Arc::get_mut(&mut server_config)
        .unwrap()
        .alpn_protocols = vec![b"zirk-upgrade/1".to_vec()];
    let server = std::thread::spawn(move || -> Result<(), String> {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let (socket, _) = loop {
            match listener.accept() {
                Ok(connection) => break connection,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => return Err(format!("TCP client did not connect: {error}")),
            }
        };
        socket
            .set_nonblocking(false)
            .map_err(|error| error.to_string())?;
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        let connection = tokio_rustls::rustls::ServerConnection::new(server_config)
            .map_err(|error| error.to_string())?;
        let mut tls = tokio_rustls::rustls::StreamOwned::new(connection, socket);
        let mut request = [0; 4];
        tls.read_exact(&mut request)
            .map_err(|error| error.to_string())?;
        if &request != b"ping" {
            return Err(format!("unexpected upgraded TLS request: {request:?}"));
        }
        tls.write_all(b"pong").map_err(|error| error.to_string())?;
        match listener.accept() {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
            Ok(_) => Err("TLS upgrade opened a second TCP connection".into()),
            Err(error) => Err(format!("could not check accepted connections: {error}")),
        }
    });

    let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
    let root_literal = root
        .iter()
        .map(|byte| format!("{byte} as Byte"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        r#"import {{ TCPStream }} from std.net::tcp;
import {{ TLSNegotiatedALPN, TLSReadResult }} from std.net::tls;
import {{ stdout }} from std.io;
fn main(): Void {{
    mut roots: Array<Array<Byte>> = [[{root_literal}]];
    mut protocols: Array<String> = ["zirk-upgrade/1"];
    match TCPStream.connect("{tcp_origin}") {{
        Error(_) => stdout.println("TCP connect failed");
        Ok(tcp) => match tcp.upgrade_tls("{https_origin}", roots, false, protocols) {{
            Error(_) => stdout.println("TLS upgrade failed");
            Ok(tls) => {{
                stdout.println(tcp.is_closed().to_string());
                match tls.negotiated_alpn() {{
                    Ok(state) => match state {{
                        TLSNegotiatedALPN.NotNegotiated => stdout.println("missing ALPN");
                        TLSNegotiatedALPN.Negotiated(value) => stdout.println(value);
                    }};
                    Error(_) => stdout.println("ALPN query failed");
                }};
                mut request: Array<Byte> = [112 as Byte, 105 as Byte, 110 as Byte, 103 as Byte];
                _ = tls.write_all(request);
                match tls.read(4) {{
                    TLSReadResult.Value(_) => stdout.println("same-socket TLS exchange");
                    _ => stdout.println("TLS read failed");
                }}
            }}
        }};
    }}
}}"#,
        tcp_origin = tcp_origin,
        https_origin = https_origin,
    );

    let project = workspace("approved_std_net_tcp_tls_upgrade");
    let home = workspace("approved_std_net_tcp_tls_upgrade_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.net.tcp.tls-upgrade.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{tcp_origin}\", \"{https_origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved Zirk TCP-to-TLS upgrade");
    let server_result = server.join().expect("upgrade fixture should not panic");
    assert!(
        server_result.is_ok(),
        "{server_result:?}; client stdout: {}; stderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        run.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "true\nzirk-upgrade/1\nsame-socket TLS exchange\n"
    );
}

#[test]
fn bundled_std_net_tls_client_identity_completes_approved_mutual_authentication() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use tokio_rustls::rustls::{RootCertStore, server::WebPkiClientVerifier};

    let server_certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let server_private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let client_ca = include_bytes!("../../zirk-runtime/testdata/mtls-client-ca.der");
    let client_certificate = include_bytes!("../../zirk-runtime/testdata/mtls-client.der");
    let mut client_roots = RootCertStore::empty();
    client_roots
        .add(CertificateDer::from(client_ca.to_vec()))
        .unwrap();
    let verifier = WebPkiClientVerifier::builder(std::sync::Arc::new(client_roots))
        .build()
        .unwrap();
    let mut server_config = tokio_rustls::rustls::ServerConfig::builder()
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![CertificateDer::from(server_certificate.to_vec())],
            PrivateKeyDer::try_from(server_private_key.to_vec()).unwrap(),
        )
        .unwrap();
    server_config.alpn_protocols = vec![b"zirk-mtls-test/1".to_vec()];

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let origin = format!("https://127.0.0.1:{}", address.port());
    let server = std::thread::spawn(move || -> Result<(), String> {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let (socket, _) = loop {
            match listener.accept() {
                Ok(connection) => break connection,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => return Err(format!("mTLS client did not connect: {error}")),
            }
        };
        socket
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        runtime.block_on(async move {
            let socket = tokio::net::TcpStream::from_std(socket).map_err(|e| e.to_string())?;
            let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(server_config));
            let mut stream = acceptor.accept(socket).await.map_err(|e| e.to_string())?;
            if stream.get_ref().1.alpn_protocol() != Some(b"zirk-mtls-test/1".as_slice()) {
                return Err("mTLS ALPN did not negotiate".to_owned());
            }
            let peer_chain = stream
                .get_ref()
                .1
                .peer_certificates()
                .ok_or_else(|| "client certificate was not presented".to_owned())?;
            if peer_chain.first().map(|cert| cert.as_ref()) != Some(client_certificate.as_slice()) {
                return Err("unexpected client certificate".to_owned());
            }
            let mut request = [0; 4];
            stream
                .read_exact(&mut request)
                .await
                .map_err(|error| error.to_string())?;
            if &request != b"mTLS" {
                return Err(format!("unexpected mTLS request: {request:?}"));
            }
            stream
                .write_all(b"ok")
                .await
                .map_err(|error| error.to_string())
        })
    });

    let der_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let root_literal = der_literal(include_bytes!(
        "../../zirk-runtime/testdata/tls-loopback-root.der"
    ));
    let client_certificate_literal = der_literal(client_certificate);
    let client_key_literal = der_literal(include_bytes!(
        "../../zirk-runtime/testdata/mtls-client-key.der"
    ));
    let source = format!(
        r#"import {{ TLSReadResult, TLSError, TLSStream }} from std.net::tls;
import {{ stdout }} from std.io;
fn read(stream: TLSStream): TLSReadResult<Array<Byte>> {{ return stream.read(2); }}
fn tls_write(stream: TLSStream, bytes: Array<Byte>): Result<Void, TLSError> {{ return stream.write_all(bytes); }}
fn main(): Void {{
    mut roots: Array<Array<Byte>> = [[{root_literal}]];
    mut chain: Array<Array<Byte>> = [[{client_certificate_literal}]];
    mut key: Array<Byte> = [{client_key_literal}];
    mut protocols: Array<String> = ["zirk-mtls-test/1"];
    match TLSStream.connect_with_client_identity(
        "{origin}", roots, chain, key, false, protocols,
    ) {{
        Error(error) => stdout.println(error.to_string());
        Ok(stream) => {{
            match stream.negotiated_alpn() {{
                Ok(state) => match state {{
                    TLSNegotiatedALPN.NotNegotiated => stdout.println("missing ALPN");
                    TLSNegotiatedALPN.Negotiated(value) => stdout.println(value);
                }};
                Error(_) => stdout.println("ALPN query failed");
            }};
            mut request: Array<Byte> = [109 as Byte, 84 as Byte, 76 as Byte, 83 as Byte];
            _ = tls_write(stream, request);
            match read(stream) {{
                TLSReadResult.Value(_) => stdout.println("mutual TLS exchange");
                _ => stdout.println("TLS read failed");
            }}
            _ = stream.close();
        }}
    }}
}}"#,
        origin = origin,
    );

    let project = workspace("approved_std_net_mtls_client");
    let home = workspace("approved_std_net_mtls_client_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.net.tls.mtls.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();

    seed_exact_test_consent(&project, &home);
    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved Zirk mTLS client");
    let server_result = server.join().expect("mTLS fixture should not panic");
    assert!(
        server_result.is_ok(),
        "{server_result:?}; client stdout: {}; stderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        run.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "zirk-mtls-test/1\nmutual TLS exchange\n"
    );
}

#[test]
fn bundled_std_net_tls_listener_checks_permission_before_identity_parsing() {
    let source = r#"import { TLSError, TLSResourceError, TLSListener, TLSStream } from std.net::tls;
import { stdout } from std.io;
fn accept(listener: TLSListener): Result<TLSStream, TLSError> { return listener.accept(); }
fn close_listener(listener: TLSListener): Result<Void, TLSResourceError> { return listener.close(); }
fn listener_is_closed(listener: TLSListener): Boolean { return listener.is_closed(); }
fn peer_address(stream: TLSStream): Result<String, TLSError> { return stream.peer_address(); }
fn main(): Void {
    mut certificate_chain: Array<Array<Byte>> = Array(1);
    mut certificate: Array<Byte> = Array(1);
    mut private_key: Array<Byte> = Array(1);
    mut client_roots: Array<Array<Byte>> = Array(1);
    certificate[0] = 1 as Byte;
    private_key[0] = 1 as Byte;
    certificate_chain[0] = certificate;
    client_roots[0] = certificate;
    match TLSListener.bind(
        "tcp://127.0.0.1:0",
        certificate_chain,
        private_key,
        false,
    ) {
        Ok(_) => stdout.println("unexpected listener");
        Error(error) => match error {
            TLSError.PermissionDenied => stdout.println("permission denied");
            _ => stdout.println("wrong error");
        };
    };
    match TLSListener.bind_with_client_auth(
        "tcp://127.0.0.1:0",
        certificate_chain,
        private_key,
        client_roots,
        false,
    ) {
        Ok(_) => stdout.println("unexpected mutual-auth listener");
        Error(error) => match error {
            TLSError.PermissionDenied => stdout.println("mutual auth permission denied");
            _ => stdout.println("wrong mutual-auth error");
        };
    };
}"#;
    let output = crate_of("standard_net_tls_listener_denied", &[("main.zrk", source)]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "permission denied\nmutual auth permission denied\n"
    );
}

#[test]
fn bundled_std_net_tls_listener_reports_invalid_server_identity_after_approval() {
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);
    let valid_certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der")
        .iter()
        .map(|byte| format!("{byte} as Byte"))
        .collect::<Vec<_>>()
        .join(", ");
    let valid_private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der")
        .iter()
        .map(|byte| format!("{byte} as Byte"))
        .collect::<Vec<_>>()
        .join(", ");

    let source = format!(
        r#"import {{ TLSError, TLSListener }} from std.net::tls;
import {{ stdout }} from std.io;
fn main(): Void {{
    mut malformed: Array<Byte> = [1 as Byte];
    mut empty_chain: Array<Array<Byte>> = Array(0);
    mut malformed_chain: Array<Array<Byte>> = [malformed];
    mut certificate: Array<Byte> = [{valid_certificate}];
    mut valid_chain: Array<Array<Byte>> = [certificate];
    mut valid_private_key: Array<Byte> = [{valid_private_key}];
    match TLSListener.bind("tcp://127.0.0.1:{port}", empty_chain, malformed, false) {{
        Error(error) => match error {{
            TLSError.InvalidServerIdentity => stdout.println("empty chain rejected");
            _ => stdout.println("wrong empty-chain error");
        }}
        Ok(_) => stdout.println("empty chain unexpectedly accepted");
    }}
    match TLSListener.bind("tcp://127.0.0.1:{port}", malformed_chain, malformed, false) {{
        Error(error) => match error {{
            TLSError.InvalidServerIdentity => stdout.println("malformed DER rejected");
            _ => stdout.println("wrong malformed-DER error");
        }}
        Ok(_) => stdout.println("malformed DER unexpectedly accepted");
    }}
    match TLSListener.bind("tcp://127.0.0.1:{port}", valid_chain, malformed, false) {{
        Error(error) => match error {{
            TLSError.InvalidServerIdentity => stdout.println("malformed private key rejected");
            _ => stdout.println("wrong malformed-private-key error");
        }}
        Ok(_) => stdout.println("malformed private key unexpectedly accepted");
    }}
    match TLSListener.bind("tcp://127.0.0.1:{port}", valid_chain, valid_private_key, false) {{
        Error(_) => stdout.println("invalid identity left the listener bound");
        Ok(listener) => {{
            stdout.println("listener remained bindable");
            _ = listener.close();
        }}
    }}
}}"#,
    );
    let project = workspace("approved_std_net_tls_invalid_identity");
    let home = workspace("approved_std_net_tls_invalid_identity_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.net.tls.invalid_identity.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"127.0.0.1:{port}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved invalid TLS identity cases");
    assert!(
        run.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "empty chain rejected\nmalformed DER rejected\nmalformed private key rejected\nlistener remained bindable\n"
    );
}

#[test]
fn bundled_std_net_tls_listener_completes_approved_public_api_handshake() {
    use std::io::Read;

    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);

    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let byte_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let source = format!(
        r#"import {{ TLSError, TLSResourceError, TLSReadResult, TLSListener, TLSStream }} from std.net::tls;
import {{ stdout }} from std.io;
fn accept(listener: TLSListener): Result<TLSStream, TLSError> {{ return listener.accept(); }}
fn read(stream: TLSStream): TLSReadResult<Array<Byte>> {{ return stream.read(4); }}
fn tls_write(stream: TLSStream, bytes: Array<Byte>): Result<Void, TLSError> {{ return stream.write_all(bytes); }}
fn close(listener: TLSListener): Result<Void, TLSResourceError> {{ return listener.close(); }}
fn main(): Void {{
    mut cert: Array<Byte> = [{certificate}];
    mut key: Array<Byte> = [{private_key}];
    mut chain: Array<Array<Byte>> = [cert];
    match TLSListener.bind("tcp://127.0.0.1:{port}", chain, key, false) {{
        Error(_) => stdout.println("bind failed");
        Ok(listener) => {{
            stdout.println("ready");
            match accept(listener) {{
                Error(_) => stdout.println("accept failed");
                Ok(stream) => {{
                    match read(stream) {{
                        TLSReadResult.Value(_) => {{
                            mut response: Array<Byte> = [112 as Byte, 111 as Byte, 110 as Byte, 103 as Byte];
                            _ = tls_write(stream, response);
                            stdout.println("served");
                        }}
                        _ => stdout.println("read failed");
                    }}
                }}
            }}
            _ = close(listener);
        }}
    }}
}}"#,
        certificate = byte_literal(certificate),
        private_key = byte_literal(private_key),
    );

    let project = workspace("approved_std_net_tls_server");
    let home = workspace("approved_std_net_tls_server_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.net.tls.server.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"127.0.0.1:{port}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();

    seed_exact_test_consent(&project, &home);

    let mut child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start compiled Zirk TLS server");
    let client = std::thread::spawn(move || -> Result<(), String> {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let socket = loop {
            match std::net::TcpStream::connect(("127.0.0.1", port)) {
                Ok(socket) => break socket,
                Err(error) if std::time::Instant::now() < deadline => {
                    let _ = error;
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => return Err(format!("could not connect to TLS listener: {error}")),
            }
        };
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
        let mut roots = tokio_rustls::rustls::RootCertStore::empty();
        roots
            .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
                root.to_vec(),
            ))
            .map_err(|error| error.to_string())?;
        let config = std::sync::Arc::new(
            tokio_rustls::rustls::ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        );
        let name = tokio_rustls::rustls::pki_types::ServerName::try_from("localhost".to_owned())
            .map_err(|error| error.to_string())?;
        let connection = tokio_rustls::rustls::ClientConnection::new(config, name)
            .map_err(|error| error.to_string())?;
        let mut tls = tokio_rustls::rustls::StreamOwned::new(connection, socket);
        tls.write_all(b"ping").map_err(|error| error.to_string())?;
        let mut response = [0; 4];
        tls.read_exact(&mut response)
            .map_err(|error| error.to_string())?;
        if &response != b"pong" {
            return Err(format!("unexpected TLS response: {response:?}"));
        }
        Ok(())
    });

    let client_result = client.join().expect("TLS client thread should not panic");
    if let Err(error) = client_result {
        end_program(&mut child);
        let output = child.wait_with_output().unwrap();
        panic!(
            "public TLS client failed: {error}; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "status: {}; stdout: {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = normalize(&String::from_utf8_lossy(&output.stdout));
    assert!(stdout.contains("ready\n"), "{stdout}");
    assert!(stdout.contains("served\n"), "{stdout}");
}

#[test]
fn bundled_std_net_tls_listener_requires_client_identity_and_exposes_validated_fingerprint() {
    use std::io::Read;

    use sha2::{Digest, Sha256};

    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);
    let literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let server_cert = literal(include_bytes!(
        "../../zirk-runtime/testdata/tls-loopback-cert.der"
    ));
    let server_key = literal(include_bytes!(
        "../../zirk-runtime/testdata/tls-loopback-key.der"
    ));
    let client_ca = literal(include_bytes!(
        "../../zirk-runtime/testdata/mtls-client-ca.der"
    ));
    let source = format!(
        r#"import {{ TLSPeerCertificateFingerprint, TLSError, TLSReadResult, TLSListener, TLSStream }} from std.net::tls;
import {{ stdout }} from std.io;
fn accept(listener: TLSListener): Result<TLSStream, TLSError> {{ return listener.accept(); }}
fn read(stream: TLSStream): TLSReadResult<Array<Byte>> {{ return stream.read(4); }}
fn tls_write(stream: TLSStream, bytes: Array<Byte>): Result<Void, TLSError> {{ return stream.write_all(bytes); }}
fn main(): Void {{
    mut cert: Array<Byte> = [{server_cert}];
    mut chain: Array<Array<Byte>> = [cert];
    mut key: Array<Byte> = [{server_key}];
    mut ca: Array<Byte> = [{client_ca}];
    mut roots: Array<Array<Byte>> = [ca];
    match TLSListener.bind_with_client_auth(
        "tcp://127.0.0.1:{port}", chain, key, roots, false,
    ) {{
        Error(error) => stdout.println(error.to_string());
        Ok(listener) => {{
            match accept(listener) {{
                Error(error) => match error {{
                    TLSError.TlsHandshake => stdout.println("client without identity rejected");
                    _ => stdout.println("unexpected unauthenticated error");
                }};
                Ok(_) => stdout.println("client without identity accepted");
            }}
            match accept(listener) {{
            Error(error) => stdout.println(error.to_string());
            Ok(stream) => {{
                match stream.peer_certificate_sha256() {{
                    Error(_) => stdout.println("fingerprint error");
                    Ok(state) => match state {{
                        TLSPeerCertificateFingerprint.Unavailable => stdout.println("client identity missing");
                        TLSPeerCertificateFingerprint.Sha256(value) => stdout.println(value);
                    }};
                }};
                match read(stream) {{
                    TLSReadResult.Value(_) => {{
                        mut response: Array<Byte> = [112 as Byte, 111 as Byte, 110 as Byte, 103 as Byte];
                        _ = tls_write(stream, response);
                        stdout.println("served mTLS");
                    }}
                    _ => stdout.println("TLS read failed");
                }}
            }}
            }}
        }}
    }}
}}"#,
        port = port,
    );
    let client_cert = include_bytes!("../../zirk-runtime/testdata/mtls-client.der");
    let expected_fingerprint = Sha256::digest(client_cert)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let project = workspace("approved_std_net_tls_mtls_server");
    let home = workspace("approved_std_net_tls_mtls_server_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.net.tls.mtls_server.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"127.0.0.1:{port}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();

    seed_exact_test_consent(&project, &home);
    let mut child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start compiled Zirk mTLS server");

    let client = std::thread::spawn(move || -> Result<(), String> {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let unauthenticated_socket = loop {
            match std::net::TcpStream::connect(("127.0.0.1", port)) {
                Ok(socket) => break socket,
                Err(error) if std::time::Instant::now() < deadline => {
                    let _ = error;
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => return Err(format!("could not connect to mTLS listener: {error}")),
            }
        };
        unauthenticated_socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        let unauthenticated_config = std::sync::Arc::new(
            tokio_rustls::rustls::ClientConfig::builder()
                .with_root_certificates({
                    let mut roots = tokio_rustls::rustls::RootCertStore::empty();
                    roots
                        .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
                            include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der")
                                .to_vec(),
                        ))
                        .map_err(|error| error.to_string())?;
                    roots
                })
                .with_no_client_auth(),
        );
        let unauthenticated_name =
            tokio_rustls::rustls::pki_types::ServerName::try_from("localhost".to_owned())
                .map_err(|error| error.to_string())?;
        let unauthenticated_connection = tokio_rustls::rustls::ClientConnection::new(
            unauthenticated_config,
            unauthenticated_name,
        )
        .map_err(|error| error.to_string())?;
        let mut unauthenticated = tokio_rustls::rustls::StreamOwned::new(
            unauthenticated_connection,
            unauthenticated_socket,
        );
        let rejected = unauthenticated.write_all(b"ping").is_err()
            || unauthenticated.read(&mut [0; 1]).is_err();
        if !rejected {
            return Err("server accepted a client without a certificate".to_owned());
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let socket = loop {
            match std::net::TcpStream::connect(("127.0.0.1", port)) {
                Ok(socket) => break socket,
                Err(error) if std::time::Instant::now() < deadline => {
                    let _ = error;
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => return Err(format!("could not reconnect to mTLS listener: {error}")),
            }
        };
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        let mut roots = tokio_rustls::rustls::RootCertStore::empty();
        roots
            .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
                include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der").to_vec(),
            ))
            .map_err(|error| error.to_string())?;
        let client_chain = vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
            client_cert.to_vec(),
        )];
        let client_key = tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(
            include_bytes!("../../zirk-runtime/testdata/mtls-client-key.der").to_vec(),
        )
        .map_err(|error| error.to_string())?;
        let config = std::sync::Arc::new(
            tokio_rustls::rustls::ClientConfig::builder()
                .with_root_certificates(roots)
                .with_client_auth_cert(client_chain, client_key)
                .map_err(|error| error.to_string())?,
        );
        let name = tokio_rustls::rustls::pki_types::ServerName::try_from("localhost".to_owned())
            .map_err(|error| error.to_string())?;
        let connection = tokio_rustls::rustls::ClientConnection::new(config, name)
            .map_err(|error| error.to_string())?;
        let mut tls = tokio_rustls::rustls::StreamOwned::new(connection, socket);
        tls.write_all(b"ping").map_err(|error| error.to_string())?;
        let mut response = [0; 4];
        tls.read_exact(&mut response)
            .map_err(|error| error.to_string())?;
        if &response != b"pong" {
            return Err(format!("unexpected mTLS response: {response:?}"));
        }
        Ok(())
    });
    let client_result = client.join().expect("mTLS client thread should not panic");
    if let Err(error) = client_result {
        end_program(&mut child);
        let output = child.wait_with_output().unwrap();
        panic!(
            "mTLS client failed: {error}; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = normalize(&String::from_utf8_lossy(&output.stdout));
    assert!(stdout.contains(&expected_fingerprint), "stdout: {stdout}");
    assert!(
        !stdout.contains("client identity missing"),
        "stdout: {stdout}"
    );
}

#[test]
fn bundled_http1_server_interoperates_with_independent_hyper_peer() {
    use hyper::client::conn::http1;

    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    let project = workspace("approved_std_http1_hyper_server");
    let home = workspace("approved_std_http1_hyper_server_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http1.hyper.server.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"{}\"]; during: runtime; }}\n}}\n}}\n",
            address
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPError, HTTPMethod, HTTPNext, HTTPRequest, HTTPResponse, HTTPRouteHandler, HTTPRouteParameters, HTTPRouter, HTTPServer }} from std.http;
import {{ stdout }} from std.io;
fn reply(_request: HTTPRequest, _parameters: HTTPRouteParameters): HTTPResponse {{
    return HTTPResponse.from_text(200, "zirk-http1-server");
}}
fn main(): Void {{
    match HTTPServer.bind("tcp://{address}") {{
        Error(error) => stdout.println(error.to_string());
        Ok(listener) => {{
            mut router: HTTPRouter = HTTPRouter();
            mut generated_routes: List<HTTPRouteHandler> = List();
            generated_routes.add(HTTPRouteHandler.create("GET", "/interop", -1, reply));
            _ = router.register_route_table(generated_routes);
            match router.serve_and_close(listener, 1) {{
                Error(error) => stdout.println(error.to_string());
                Ok(_) => stdout.println("served");
            }}
        }}
    }}
}}"#
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start compiled-Zirk HTTP/1.1 server");
    let peer = std::thread::spawn(move || -> Result<(u16, String), String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        runtime.block_on(async move {
            let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
            let socket = loop {
                match tokio::net::TcpStream::connect(address).await {
                    Ok(socket) => break socket,
                    Err(error) if std::time::Instant::now() < deadline => {
                        let _ = error;
                        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    }
                    Err(error) => {
                        return Err(format!("could not connect to Zirk HTTP server: {error}"));
                    }
                }
            };
            let (mut sender, connection) = http1::handshake(hyper_util::rt::TokioIo::new(socket))
                .await
                .map_err(|error| error.to_string())?;
            let driver = tokio::spawn(connection);
            let request = hyper::Request::builder()
                .method(hyper::Method::GET)
                .uri(format!("http://{address}/interop"))
                .body(http_body_util::Empty::<bytes::Bytes>::new())
                .map_err(|error| error.to_string())?;
            let response = sender
                .send_request(request)
                .await
                .map_err(|error| error.to_string())?;
            let status = response.status().as_u16();
            let body = http_body_util::BodyExt::collect(response.into_body())
                .await
                .map_err(|error| error.to_string())?
                .to_bytes();
            let body = String::from_utf8(body.to_vec()).map_err(|error| error.to_string())?;
            let _ = driver.await;
            Ok((status, body))
        })
    });

    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "status: {}; stdout: {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        peer.join().expect("Hyper peer must not panic").unwrap(),
        (200, "zirk-http1-server".to_owned())
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "served\n"
    );
}

#[test]
fn generated_framework_routes_use_application_and_fresh_request_scopes_over_loopback() {
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    let project = workspace("framework_generated_request_scopes");
    let home = workspace("framework_generated_request_scopes_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"framework.generated.scopes.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"{}\"]; during: runtime; }}\n}}\n}}\n",
            address
        ),
    )
    .unwrap();
    std::fs::write(
        project.join("src/framework.zrk"),
        r#"share class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
share class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }
share class RouteErrorDescriptor { construct(public error_type: String, public status: Int32, public public_message: String) {} }
share class RouteParameterDescriptor { construct(public parameter: String, public position: String, public label: String, public type_name: String, public binding: String, public key: String, public validators: Array<String>) {} }
share fn no_strings(): Array<String> { return []; }
share fn dec Provide(token: String, scope: String) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, no_strings())); } _ => {} } } }
share fn dec Route(path: String) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("POST", path, target.name, "String", "text/plain")); } _ => {} } } }
share fn dec MapError(error_type: String, status: Int32, public_message: String) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_error", RouteErrorDescriptor(error_type, status, public_message)); } _ => {} } } }
share fn dec Inject() { parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, target.position, target.name, target.type_name, "dependency", "", no_strings())); } _ => {} } } }
share fn dec Path(key: String, validators: Array<String>) { parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, target.position, target.name, target.type_name, "path", key, validators)); } _ => {} } } }
share fn dec Body(validators: Array<String>) { parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, target.position, target.name, target.type_name, "json_body", "", validators)); } _ => {} } } }
"#,
    )
    .unwrap();
    std::fs::write(
        project.join("src/errors.zrk"),
        r#"share class ServiceFailure implements Throwable {
    construct() {}
    message(): String { return "internal secret must not escape"; }
    code(): String { return "SERVICE_FAILURE"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}
"#,
    )
    .unwrap();
    std::fs::write(
        project.join("src/services.zrk"),
        r#"import { Provide } from "./framework";
import { stdout } from std.io;
share class ApplicationService implements Resource<Error> {
    private mut visits: Int32;
    private mut closed: Boolean;
    construct() { this.visits = 0; this.closed = false; }
    next(): Int32 { this.visits = this.visits + 1; return this.visits; }
    private nothing(): Void { return; }
    close(): Result<Void, Error> { this.closed = true; stdout.println("application-closed"); return Ok(this.nothing()); }
    is_closed(): Boolean { return this.closed; }
}
share class RequestService implements Resource<Error> {
    private mut visits: Int32;
    private mut closed: Boolean;
    construct() { this.visits = 0; this.closed = false; }
    next(): Int32 { this.visits = this.visits + 1; return this.visits; }
    private nothing(): Void { return; }
    close(): Result<Void, Error> { this.closed = true; stdout.println("request-closed"); return Ok(this.nothing()); }
    is_closed(): Boolean { return this.closed; }
}
@Provide("ApplicationService", "application") share fn make_application_service(): ApplicationService { return ApplicationService(); }
@Provide("RequestService", "request") share fn make_request_service(): RequestService { return RequestService(); }
"#,
    )
    .unwrap();
    std::fs::write(
        project.join("src/routes.zrk"),
        r#"import { HTTPResponse } from std.http;
import { Route, MapError, Inject, Path, Body, no_strings } from "./framework";
import { ApplicationService, RequestService } from "./services";
import { ServiceFailure } from "./errors";
@MapError("ServiceFailure", 503, "service unavailable") @Route("/scope/\{id\}") share fn scoped(@Path("id", ["min:1"]) id: Int32, @Body(no_strings()) count: Int32, @Inject application: ApplicationService, @Inject request: RequestService): HTTPResponse throws ServiceFailure {
    if id == 9 { throw ServiceFailure(); }
    mut application_visit: Int32 = application.next();
    mut request_visit: Int32 = request.next();
    return HTTPResponse.from_text(200, id.to_string() + ":" + count.to_string() + ":" + application_visit.to_string() + ":" + request_visit.to_string());
}
"#,
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPRouter, HTTPServer }} from std.http;
import {{ stdout }} from std.io;
import {{ scoped }} from "./routes";
import {{ make_application_service, make_request_service }} from "./services";
fn main(): Void {{
    mut router: HTTPRouter = HTTPRouter();
    match router.register_route_table(_zirk_framework_routes_create()) {{
        Error(_) => stdout.println("route registration failed");
        Ok(_) => match HTTPServer.bind("tcp://{address}") {{
            Error(_) => stdout.println("server bind failed");
            Ok(listener) => match router.serve(listener, 3) {{
                Error(_) => stdout.println("server failed");
                Ok(_) => stdout.println("served");
            }}
        }}
    }}
}}"#
        ),
    )
    .unwrap();
    seed_exact_test_consent(&project, &home);
    let mut frontend_diagnostics = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&project, &mut frontend_diagnostics)
        .unwrap_or_else(|| {
            panic!(
                "generated route frontend failed: {}",
                frontend_diagnostics.render(zirk_diagnostics::RenderStyle::Human)
            )
        });
    let api_document = zirk_cli::framework_openapi::generate(
        &frontend.framework_metadata_graph,
        &frontend.route_parameter_bindings,
        "Generated scopes fixture",
    )
    .expect("typed generated HTTP metadata must produce an API document");
    let api_document: serde_json::Value =
        serde_json::from_str(&api_document).expect("OpenAPI output must be valid JSON");
    assert_eq!(
        api_document["paths"]["/scope/{id}"]["post"]["requestBody"]["content"]["application/json"]
            ["schema"]["type"],
        "integer"
    );
    assert_eq!(
        api_document["paths"]["/scope/{id}"]["post"]["responses"]["200"]["content"]["text/plain"]["schema"]
            ["type"],
        "string"
    );
    assert_eq!(
        api_document["paths"]["/scope/{id}"]["post"]["responses"]["503"]["description"],
        "service unavailable"
    );
    assert!(
        frontend
            .checked
            .functions
            .contains_key("_zirk_framework_routes_create"),
        "metadata: {:?}; provider plan: {:?}; bindings: {:?}; generated sources: {:?}",
        frontend
            .framework_metadata_graph
            .iter()
            .map(|record| (
                record.schema.as_str(),
                record.target_name.as_str(),
                record.target.id.as_str()
            ))
            .collect::<Vec<_>>(),
        frontend.provider_plan,
        frontend.route_parameter_bindings,
        frontend
            .sources
            .files()
            .map(|(_, source)| source.name().to_owned())
            .collect::<Vec<_>>()
    );
    let generated_di_source = frontend
        .sources
        .files()
        .find(|(_, source)| source.name().ends_with(".zirk-framework-di.generated.zrk"))
        .map(|(_, source)| source.text())
        .expect("generated provider and route source");
    assert!(
        generated_di_source
            .contains("HTTPRouteHandler.create_with_lifecycle(\"POST\", \"/scope/:id\""),
        "route was silently omitted; metadata: {:?}; provider plan: {:?}; bindings: {:?}; generated source: {generated_di_source}",
        frontend
            .framework_metadata_graph
            .iter()
            .map(|record| (
                record.schema.as_str(),
                record.target_name.as_str(),
                record.target.id.as_str(),
                &record.descriptor
            ))
            .collect::<Vec<_>>(),
        frontend.provider_plan,
        frontend.route_parameter_bindings,
    );
    let mut child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start generated framework HTTP server");

    let client_result = (|| -> Result<Vec<String>, String> {
        let mut bodies = Vec::new();
        for (request_path, body) in [("/scope/2", "3"), ("/scope/0", "0"), ("/scope/9", "3")] {
            // This generated application compiles several framework modules
            // before it binds the listener. Under a full workspace run, allow
            // enough time for that first native build to finish.
            let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
            let mut stream = loop {
                match std::net::TcpStream::connect(address) {
                    Ok(stream) => break stream,
                    Err(error) if std::time::Instant::now() < deadline => {
                        let _ = error;
                        std::thread::sleep(std::time::Duration::from_millis(25));
                    }
                    Err(error) => {
                        return Err(format!("could not connect to scoped route: {error}"));
                    }
                }
            };
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .map_err(|error| error.to_string())?;
            stream
                .write_all(format!("POST {request_path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes())
                .map_err(|error| error.to_string())?;
            let mut response = Vec::new();
            stream
                .read_to_end(&mut response)
                .map_err(|error| error.to_string())?;
            let response = String::from_utf8(response).map_err(|error| error.to_string())?;
            let (headers, body) = response
                .split_once("\r\n\r\n")
                .ok_or_else(|| format!("malformed HTTP response: {response:?}"))?;
            bodies.push(format!("{headers}\n{body}"));
        }
        Ok(bodies)
    })();

    if let Err(error) = client_result {
        end_program(&mut child);
        let output = child.wait_with_output().unwrap();
        panic!(
            "scoped route client failed: {error}; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let bodies = client_result.unwrap();
    assert!(
        bodies[2].starts_with("HTTP/1.1 503"),
        "declared application errors use the declared status: {}",
        bodies[2]
    );
    assert!(
        bodies[2].ends_with("service unavailable"),
        "declared application errors use the safe public message: {}",
        bodies[2]
    );
    assert!(
        !bodies[2].contains("internal secret"),
        "internal error details must not reach the client"
    );
    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(bodies[0].contains("HTTP/1.1 200"), "{}", bodies[0]);
    assert!(bodies[0].ends_with("2:3:1:1"), "{}", bodies[0]);
    assert!(bodies[1].contains("HTTP/1.1 400"), "{}", bodies[1]);
    assert!(
        bodies[1].ends_with("Invalid route parameter"),
        "{}",
        bodies[1]
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)).trim(),
        "request-closed\nrequest-closed\nrequest-closed\napplication-closed\nserved"
    );
}

#[test]
fn fastapi_like_demo_serves_its_typed_route_over_loopback() {
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let project = workspace("framework_demo_fastapi");
    let home = workspace("framework_demo_fastapi_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/62-fastapi-service");
    let manifest = include_str!("../../../demo/62-fastapi-service/.zkinit")
        .replace("127.0.0.1:18762", &address.to_string());
    std::fs::write(project.join(".zkinit"), manifest).unwrap();
    for file in ["framework.zrk", "errors.zrk", "services.zrk", "routes.zrk"] {
        std::fs::copy(demo.join("src").join(file), project.join("src").join(file)).unwrap();
    }
    let main = include_str!("../../../demo/62-fastapi-service/src/main.zrk")
        .replace("127.0.0.1:18762", &address.to_string());
    std::fs::write(project.join("src/main.zrk"), main).unwrap();
    let manifest = zirk_cli::project::parse_manifest(
        &std::fs::read_to_string(project.join(".zkinit")).unwrap(),
    )
    .unwrap();
    let mut scopes = test_permission_scopes(&manifest);
    scopes.of_mut("local").network_listen = [address.to_string()].into();
    seed_exact_test_consent_with_scopes(&project, &home, scopes);

    let mut child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the FastAPI-like demo");
    let client_result = (|| -> Result<Vec<String>, String> {
        let mut responses = Vec::new();
        let startup_deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        for (path, body) in [("/items/2", "3"), ("/items/0", "3"), ("/items/9", "3")] {
            let mut stream = None;
            while std::time::Instant::now() < startup_deadline {
                if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
                    return Err(format!(
                        "demo exited before opening the listener (status {status})"
                    ));
                }
                match std::net::TcpStream::connect_timeout(
                    &address,
                    std::time::Duration::from_millis(50),
                ) {
                    Ok(connected) => {
                        stream = Some(connected);
                        break;
                    }
                    Err(error) if listener_is_not_ready(&error) => {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
            let mut stream =
                stream.ok_or_else(|| "the demo listener did not start in time".to_owned())?;
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .map_err(|error| error.to_string())?;
            write!(
                stream,
                "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .map_err(|error| error.to_string())?;
            let mut response = String::new();
            stream
                .read_to_string(&mut response)
                .map_err(|error| error.to_string())?;
            responses.push(response);
        }
        Ok(responses)
    })();
    let responses = match client_result {
        Ok(responses) => responses,
        Err(error) => {
            end_program(&mut child);
            let output = child.wait_with_output().unwrap();
            panic!(
                "FastAPI-like demo loopback request failed: {error}; stdout: {}; stderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    };
    assert!(responses[0].starts_with("HTTP/1.1 200"), "{}", responses[0]);
    assert!(responses[0].ends_with("2:3:1:1"), "{}", responses[0]);
    assert!(responses[1].starts_with("HTTP/1.1 400"), "{}", responses[1]);
    assert!(responses[2].starts_with("HTTP/1.1 503"), "{}", responses[2]);
    assert!(
        responses[2].ends_with("service temporarily unavailable"),
        "{}",
        responses[2]
    );
    assert!(
        !responses[2].contains("internal database credential detail"),
        "internal exception details must not reach clients"
    );
    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn nestjs_like_modules_run_guard_interceptor_and_scoped_lifecycle() {
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let project = workspace("framework_demo_nestjs");
    let home = workspace("framework_demo_nestjs_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/63-nestjs-modules");
    std::fs::copy(demo.join(".zkinit"), project.join(".zkinit")).unwrap();
    for file in [
        "framework.zrk",
        "providers.zrk",
        "catalog-controller.zrk",
        "catalog-routes.zrk",
    ] {
        std::fs::copy(demo.join("src").join(file), project.join("src").join(file)).unwrap();
    }
    let main = std::fs::read_to_string(demo.join("src/main.zrk"))
        .unwrap()
        .replace("127.0.0.1:18763", &address.to_string());
    std::fs::write(project.join("src/main.zrk"), main).unwrap();
    let manifest = zirk_cli::project::parse_manifest(
        &std::fs::read_to_string(project.join(".zkinit")).unwrap(),
    )
    .unwrap();
    let mut scopes = test_permission_scopes(&manifest);
    scopes.of_mut("local").network_listen = [address.to_string()].into();
    seed_exact_test_consent_with_scopes(&project, &home, scopes);

    let mut child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the NestJS-like demo");
    let client_result = (|| -> Result<Vec<String>, String> {
        let mut responses = Vec::new();
        let startup_deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        for authorization in [None, Some("Bearer demo")] {
            let mut stream = None;
            while std::time::Instant::now() < startup_deadline {
                if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
                    return Err(format!(
                        "demo exited before opening the listener (status {status})"
                    ));
                }
                match std::net::TcpStream::connect_timeout(
                    &address,
                    std::time::Duration::from_millis(50),
                ) {
                    Ok(connected) => {
                        stream = Some(connected);
                        break;
                    }
                    Err(error) if listener_is_not_ready(&error) => {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
            let mut stream =
                stream.ok_or_else(|| "the demo listener did not start in time".to_owned())?;
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .map_err(|error| error.to_string())?;
            let auth_header = authorization
                .map(|value| format!("Authorization: {value}\r\n"))
                .unwrap_or_default();
            write!(
                stream,
                "POST /catalog HTTP/1.1\r\nHost: localhost\r\n{auth_header}Connection: close\r\nContent-Length: 0\r\n\r\n"
            )
            .map_err(|error| error.to_string())?;
            let mut response = String::new();
            stream
                .read_to_string(&mut response)
                .map_err(|error| error.to_string())?;
            responses.push(response);
        }
        Ok(responses)
    })();
    let responses = match client_result {
        Ok(responses) => responses,
        Err(error) => {
            end_program(&mut child);
            let output = child.wait_with_output().unwrap();
            panic!(
                "NestJS-like demo loopback request failed: {error}; stdout: {}; stderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    };
    assert!(responses[0].starts_with("HTTP/1.1 401"), "{}", responses[0]);
    assert!(responses[0].ends_with("unauthorized"), "{}", responses[0]);
    assert!(responses[1].starts_with("HTTP/1.1 200"), "{}", responses[1]);
    assert!(responses[1].ends_with("catalog:1:1"), "{}", responses[1]);
    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "interceptor-before\ninterceptor-after\nrequest-closed\napplication-closed\nserved\n"
    );
}

#[test]
fn spring_like_demo_commits_rolls_back_and_closes_transactions() {
    let project = workspace("framework_demo_spring");
    let home = workspace("framework_demo_spring_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/64-spring-service");
    std::fs::copy(demo.join(".zkinit"), project.join(".zkinit")).unwrap();
    for file in [
        "entity.zrk",
        "transaction.zrk",
        "repository.zrk",
        "main.zrk",
    ] {
        std::fs::copy(demo.join("src").join(file), project.join("src").join(file)).unwrap();
    }

    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run the Spring-like service demo");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "begin\ncommit\nsaved:42\ntransaction-closed\nbegin\nrollback\nfailed:write failed\ntransaction-closed\n"
    );
}

#[test]
fn generated_application_startup_closes_resources_and_preserves_cleanup_errors() {
    let project = workspace("framework_startup_cleanup");
    let home = workspace("framework_startup_cleanup_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project \"framework.startup.cleanup.fixture\"\nkind application\nentry \"src/main.zrk\"\n",
    )
    .unwrap();
    std::fs::write(
        project.join("src/framework.zrk"),
        r#"share class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
share class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }
share class RouteParameterDescriptor { construct(public parameter: String, public position: String, public label: String, public type_name: String, public binding: String, public key: String, public validators: Array<String>) {} }
share fn no_strings(): Array<String> { return []; }
share fn dec Provide(token: String, scope: String) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, no_strings())); } _ => {} } } }
share fn dec ProvideDepends(token: String, scope: String, dependencies: Array<String>) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, dependencies)); } _ => {} } } }
share fn dec Route(path: String) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", path, target.name, "HTTPResponse", "text/plain")); } _ => {} } } }
share fn dec Inject() { parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, target.position, target.name, target.type_name, "dependency", "", no_strings())); } _ => {} } } }
"#,
    )
    .unwrap();
    std::fs::write(
        project.join("src/errors.zrk"),
        r#"share class CloseFailure implements Error {
    construct() {}
    message(): String { return "close failure"; }
    code(): String { return "CLOSE"; }
    cause(): Error? { return null; }
}
"#,
    )
    .unwrap();
    std::fs::write(
        project.join("src/services.zrk"),
        r#"import { Provide, ProvideDepends } from "./framework";
import { CloseFailure } from "./errors";
import { stdout } from std.io;
share class PrimaryFailure implements Throwable {
    construct() {}
    message(): String { return "startup failure"; }
    code(): String { return "STARTUP"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}
share class FirstService implements Resource<CloseFailure> {
    private mut closed: Boolean;
    construct() { this.closed = false; }
    private nothing(): Void { return; }
    is_closed(): Boolean { return this.closed; }
    close(): Result<Void, CloseFailure> { this.closed = true; stdout.println("closed-first"); return Error(CloseFailure()); }
}
share class SecondService { construct() {} }
@Provide("FirstService", "application") share fn make_first(): FirstService { return FirstService(); }
@ProvideDepends("SecondService", "application", ["FirstService"]) share fn make_second(first: FirstService): SecondService throws PrimaryFailure { throw PrimaryFailure(); }
"#,
    )
    .unwrap();
    std::fs::write(
        project.join("src/routes.zrk"),
        r#"import { HTTPResponse } from std.http;
import { Route, Inject } from "./framework";
import { FirstService, SecondService } from "./services";
@Route("/health") share fn health(@Inject first: FirstService, @Inject second: SecondService): HTTPResponse { return HTTPResponse.from_text(200, "ok"); }
"#,
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"import { stdout } from std.io;
import { HTTPRouteHandler } from std.http;
import { PrimaryFailure } from "./services";
import { health } from "./routes";
fn main(): Void {
    try { _ = _zirk_framework_routes_create(); stdout.println("unexpected startup success"); }
    catch PrimaryFailure(primary) {
        stdout.println("startup failure retained");
        mut cleanup: Error? = primary.suppressed();
        if cleanup != null { stdout.println("cleanup failure retained"); }
        else { stdout.println("missing cleanup failure"); }
    }
}"#,
    )
    .unwrap();
    seed_exact_test_consent(&project, &home);
    let mut diagnostics = zirk_diagnostics::DiagnosticSink::new();
    let frontend =
        zirk_cli::frontend::run_frontend(&project, &mut diagnostics).unwrap_or_else(|| {
            panic!(
                "generated startup fixture failed: {}",
                diagnostics.render(zirk_diagnostics::RenderStyle::Human)
            )
        });
    assert_eq!(
        frontend.provider_plan.construction_order.len(),
        2,
        "provider plan: {:?}; metadata: {:?}",
        frontend.provider_plan,
        frontend
            .framework_metadata_graph
            .iter()
            .map(|record| (&record.schema, &record.target_name, &record.descriptor))
            .collect::<Vec<_>>()
    );
    let generated_source = frontend
        .sources
        .files()
        .find(|(_, source)| source.name().ends_with(".zirk-framework-di.generated.zrk"))
        .map(|(_, source)| source.text())
        .expect("generated provider and route source");
    assert!(
        generated_source.contains("make_second"),
        "generated source: {generated_source}"
    );
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run generated startup cleanup fixture");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)).trim(),
        "closed-first\nstartup failure retained\ncleanup failure retained"
    );
}

#[test]
fn bundled_http_server_contains_handler_throwable_and_continues_finite_scope() {
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    let project = workspace("approved_std_http_handler_failure");
    let home = workspace("approved_std_http_handler_failure_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.handler.failure.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"{}\"]; during: runtime; }}\n}}\n}}\n",
            address
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPError, HTTPMethod, HTTPNext, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer }} from std.http;
import {{ stdout }} from std.io;

class HandlerFailure implements Throwable {{
    construct() {{}}
    message(): String {{ return "private handler detail"; }}
    code(): String {{ return "PRIVATE_HANDLER_DETAIL"; }}
    cause(): Error? {{ return null; }}
    stack_trace(): StackTrace {{ return StackTrace(); }}
}}

fn fail(_request: HTTPRequest, _parameters: HTTPRouteParameters): HTTPResponse throws HandlerFailure {{
    throw HandlerFailure();
}}

fn fail_safely(request: HTTPRequest, parameters: HTTPRouteParameters): HTTPResponse {{
    try {{
        return fail(request, parameters);
    }} catch Throwable(_) {{
        return HTTPResponse.from_text(500, "Internal Server Error");
    }}
}}

fn succeed(_request: HTTPRequest, _parameters: HTTPRouteParameters): HTTPResponse {{
    return HTTPResponse.from_text(200, "still serving");
}}

fn fail_structured(_request: HTTPRequest, _parameters: HTTPRouteParameters): Result<HTTPResponse, HTTPError> {{
    return Error(HTTPError.Transport);
}}

fn middleware_result(request: HTTPRequest, next: HTTPNext): Result<HTTPResponse, HTTPError> {{
    if request.path() == "/middleware-error" {{ return Error(HTTPError.Transport); }}
    return Ok(next.proceed(request));
}}

fn main(): Void {{
    match HTTPServer.bind("tcp://{address}") {{
        Error(error) => stdout.println(error.to_string());
        Ok(listener) => {{
            mut router: HTTPRouter = HTTPRouter();
            _ = router.route(HTTPMethod.Get, "/fail", fail_safely);
            _ = router.route_result(HTTPMethod.Get, "/structured", fail_structured);
            _ = router.route(HTTPMethod.Get, "/ok", succeed);
            _ = router.add_middleware_result(middleware_result);
            match router.serve_and_close(listener, 4) {{
                Error(error) => stdout.println(error.to_string());
                Ok(_) => stdout.println("served both requests");
            }}
        }}
    }}
}}"#
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start compiled Zirk server with throwing handler");
    let peer = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let mut responses = Vec::new();
        for path in ["/fail", "/structured", "/middleware-error", "/ok"] {
            let mut stream = loop {
                match std::net::TcpStream::connect(address) {
                    Ok(stream) => break stream,
                    Err(error) if std::time::Instant::now() < deadline => {
                        let _ = error;
                        std::thread::sleep(std::time::Duration::from_millis(25));
                    }
                    Err(error) => panic!("could not connect to Zirk server: {error}"),
                }
            };
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            write!(
                stream,
                "GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let mut response = String::new();
            std::io::Read::read_to_string(&mut stream, &mut response).unwrap();
            responses.push(response);
        }
        responses
    });
    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "status: {}; stdout: {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let responses = peer.join().expect("HTTP peer must not panic");
    assert!(responses[0].starts_with("HTTP/1.1 500"), "{}", responses[0]);
    assert!(
        responses[0].contains("Internal Server Error"),
        "{}",
        responses[0]
    );
    assert!(
        !responses[0].contains("private handler detail"),
        "{}",
        responses[0]
    );
    assert!(responses[1].starts_with("HTTP/1.1 500"), "{}", responses[1]);
    assert!(
        responses[1].contains("Internal Server Error"),
        "{}",
        responses[1]
    );
    assert!(!responses[1].contains("Transport"), "{}", responses[1]);
    assert!(responses[2].starts_with("HTTP/1.1 500"), "{}", responses[2]);
    assert!(
        responses[2].contains("Internal Server Error"),
        "{}",
        responses[2]
    );
    assert!(!responses[2].contains("Transport"), "{}", responses[2]);
    assert!(responses[3].starts_with("HTTP/1.1 200"), "{}", responses[3]);
    assert!(responses[3].contains("still serving"), "{}", responses[3]);
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "served both requests\n"
    );
}

#[test]
fn bundled_http_server_serves_over_an_accepted_tls_stream() {
    use std::io::Read;

    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);

    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let byte_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let source = format!(
        r#"import {{ TLSListener }} from std.net::tls;
import {{ HTTPError, HTTPHeaders, HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    mut cert: Array<Byte> = [{certificate}];
    mut key: Array<Byte> = [{private_key}];
    mut chain: Array<Array<Byte>> = [cert];
    match HTTPServer.bind_tls("tcp://127.0.0.1:{port}", chain, key) {{
        Error(_) => stdout.println("bind failed");
        Ok(listener) => {{
            stdout.println("ready");
            mut router: HTTPRouter = HTTPRouter();
            match router.route(HTTPMethod.Get, "/ping", (request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse => HTTPResponse.from_text(200, "secure " + request.path())) {{
                Error(_) => stdout.println("route failed");
                Ok(_) => match router.serve_tls_and_close(listener, 1) {{
                    Ok(_) => stdout.println("served");
                    Error(error) => stdout.println(error.to_string());
                }};
            }}
        }}
    }}
}}"#,
        certificate = byte_literal(certificate),
        private_key = byte_literal(private_key),
    );

    let project = workspace("approved_std_http_tls_server");
    let home = workspace("approved_std_http_tls_server_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.tls.server.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"127.0.0.1:{port}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();

    seed_exact_test_consent(&project, &home);

    let mut child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start compiled Zirk HTTPS server");
    let client = std::thread::spawn(move || -> Result<String, String> {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let socket = loop {
            match std::net::TcpStream::connect(("127.0.0.1", port)) {
                Ok(socket) => break socket,
                Err(error) if std::time::Instant::now() < deadline => {
                    let _ = error;
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => return Err(format!("could not connect to HTTPS listener: {error}")),
            }
        };
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
        let mut roots = tokio_rustls::rustls::RootCertStore::empty();
        roots
            .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
                root.to_vec(),
            ))
            .map_err(|error| error.to_string())?;
        let config = std::sync::Arc::new(
            tokio_rustls::rustls::ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        );
        let name = tokio_rustls::rustls::pki_types::ServerName::try_from("localhost".to_owned())
            .map_err(|error| error.to_string())?;
        let connection = tokio_rustls::rustls::ClientConnection::new(config, name)
            .map_err(|error| error.to_string())?;
        let mut tls = tokio_rustls::rustls::StreamOwned::new(connection, socket);
        tls.write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .map_err(|error| error.to_string())?;
        let mut response = Vec::new();
        loop {
            let mut byte = [0];
            tls.read_exact(&mut byte)
                .map_err(|error| error.to_string())?;
            response.push(byte[0]);
            if response.ends_with(b"\r\n\r\n") {
                break;
            }
            if response.len() > 16 * 1024 {
                return Err("HTTP response headers exceeded the test bound".into());
            }
        }
        let headers = std::str::from_utf8(&response).map_err(|error| error.to_string())?;
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .ok_or_else(|| "HTTP response did not include Content-Length".to_string())?;
        let body_start = response.len();
        response.resize(body_start + content_length, 0);
        tls.read_exact(&mut response[body_start..])
            .map_err(|error| error.to_string())?;
        String::from_utf8(response).map_err(|error| error.to_string())
    });

    let response = client.join().expect("HTTPS client thread should not panic");
    if let Err(error) = response {
        end_program(&mut child);
        let output = child.wait_with_output().unwrap();
        panic!(
            "public HTTPS request failed: {error}; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let response = response.unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(response.ends_with("secure /ping"), "{response}");
    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = normalize(&String::from_utf8_lossy(&output.stdout));
    assert!(stdout.contains("served\n"), "{stdout}");
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", port)).is_err(),
        "serve_tls_and_close must release the TLS listener after one connection"
    );
}

#[test]
fn json_accepts_its_full_nesting_depth_inside_a_task() {
    let output = run_stack_program(
        "json_depth_in_task",
        r#"
import { JSON, JSONLimits } from std.json;
import { stdout } from std.io;

fn work(depth: Int32): Void {
    try {
        inmut value: Dynamic = JSON.parse("[" * depth + "1" + "]" * depth);
        stdout.println(JSON.stringify(value).length);
        stdout.println(JSON.canonicalize(value).length);
    } catch RuntimeError(error) {
        stdout.println(error.code());
    }
}

// The deepest limits a caller may select.
fn work_at_hard_limit(depth: Int32): Void {
    inmut limits = JSONLimits(16777216, 512, 16777216, 1000000, 4096);
    try {
        inmut text = "[" * depth + "1" + "]" * depth;
        inmut value: Dynamic = JSON.parse_with_limits(text, limits);
        stdout.println(JSON.stringify_with_limits(value, limits).length);
    } catch RuntimeError(error) {
        stdout.println(error.code());
    }
}

fn branch(): Void {
    work(128);
    work(129);
    work_at_hard_limit(512);
    work_at_hard_limit(513);
}

fn main(): Void {
    concurrent {
        inmut job = spawn branch();
        _ = job;
    }
}
main();
"#,
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "257\n257\nE_JSON_CONVERSION\n1025\nE_JSON_CONVERSION\n"
    );
}

/// Runs `source` as a project allowed to listen on one loopback port.
fn spawn_listening_fixture(name: &str, port: u16, source: &str) -> std::process::Child {
    let project = workspace(name);
    let home = workspace(&format!("{name}_home"));
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"{}\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"127.0.0.1:{port}\"]; during: runtime; }}\n}}\n}}\n",
            name.replace('_', ".")
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();
    seed_exact_test_consent(&project, &home);
    TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start compiled Zirk HTTP server")
}

fn free_loopback_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn connect_to_fixture(port: u16) -> std::net::TcpStream {
    let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
    let stream = loop {
        match std::net::TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => break stream,
            Err(_) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(error) => panic!("could not connect to the fixture: {error}"),
        }
    };
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .unwrap();
    stream
}

fn send_get(stream: &mut std::net::TcpStream) {
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
}

/// Everything the server sends before it closes the connection.
fn read_until_closed(stream: &mut std::net::TcpStream) -> String {
    let mut bytes = Vec::new();
    let mut chunk = [0; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => bytes.extend_from_slice(&chunk[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(error) => panic!("the server did not close the connection: {error}"),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn fixture_stdout(child: std::process::Child) -> String {
    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    normalize(&String::from_utf8_lossy(&output.stdout))
}

#[test]
fn bundled_http_server_isolates_idle_and_malformed_connections() {
    let port = free_loopback_port();
    let source = format!(
        r#"
import {{ HTTPRequest, HTTPResponse, HTTPServer }} from std.http;
import {{ stdout }} from std.io;
fn respond(_request: HTTPRequest): HTTPResponse {{ return HTTPResponse.from_text(200, "ok"); }}
fn main(): Void {{
    match HTTPServer.bind("tcp://127.0.0.1:{port}") {{
        Error(_) => stdout.println("bind failed");
        Ok(listener) => {{
            match HTTPServer.serve_many(listener, 4, respond) {{
                Ok(count) => stdout.println("served " + count.to_string());
                Error(_) => stdout.println("serving failed");
            }}
        }}
    }}
}}
"#
    );
    let child = spawn_listening_fixture("http_server_isolation", port, &source);

    let mut idle = connect_to_fixture(port);
    let opened = std::time::Instant::now();
    let mut malformed = connect_to_fixture(port);
    malformed.write_all(b"not a request\r\n\r\n").unwrap();
    for _ in 0..2 {
        let mut client = connect_to_fixture(port);
        send_get(&mut client);
        let response = read_until_closed(&mut client);
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    }
    assert!(
        opened.elapsed() < std::time::Duration::from_secs(8),
        "requests waited for the idle peer: {:?}",
        opened.elapsed()
    );
    read_until_closed(&mut malformed);
    // The default header deadline releases the idle connection.
    read_until_closed(&mut idle);
    assert!(
        opened.elapsed() < std::time::Duration::from_secs(20),
        "the idle peer was held for {:?}",
        opened.elapsed()
    );

    assert_eq!(fixture_stdout(child), "served 4\n");
}

#[test]
fn bundled_http_server_handler_limit_of_one_serves_one_request_at_a_time() {
    let port = free_loopback_port();
    let source = format!(
        r#"
import {{ HTTPRequest, HTTPResponse, HTTPServer, HTTPServerControl, HTTPServerOptions }} from std.http;
import {{ stdout }} from std.io;
fn respond(_request: HTTPRequest): HTTPResponse {{
    stdout.println("start");
    Timer.sleep(200ms);
    stdout.println("end");
    return HTTPResponse.from_text(200, "ok");
}}
fn main(): Void {{
    match HTTPServerOptions.create(max_requests: 3, max_handler_tasks: 1, header_timeout_ms: 1500) {{
        Error(_) => stdout.println("options failed");
        Ok(options) => {{
            match HTTPServerControl.create() {{
                Error(_) => stdout.println("control failed");
                Ok(control) => serve(control, options);
            }}
        }}
    }}
}}
fn serve(control: HTTPServerControl, options: HTTPServerOptions): Void {{
    match HTTPServer.bind("tcp://127.0.0.1:{port}") {{
        Error(_) => stdout.println("bind failed");
        Ok(listener) => {{
            match HTTPServer.serve_until_shutdown(listener, control, options, respond) {{
                Ok(count) => stdout.println("served " + count.to_string());
                Error(_) => stdout.println("serving failed");
            }}
        }}
    }}
}}
"#
    );
    let child = spawn_listening_fixture("http_server_one_handler", port, &source);

    let mut idle = connect_to_fixture(port);
    let opened = std::time::Instant::now();
    let mut first = connect_to_fixture(port);
    let mut second = connect_to_fixture(port);
    send_get(&mut first);
    send_get(&mut second);
    for client in [&mut first, &mut second] {
        let response = read_until_closed(client);
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    }
    read_until_closed(&mut idle);
    assert!(
        opened.elapsed() < std::time::Duration::from_secs(8),
        "the configured header deadline was not applied: {:?}",
        opened.elapsed()
    );

    assert_eq!(fixture_stdout(child), "start\nend\nstart\nend\nserved 3\n");
}

#[test]
fn bundled_http_server_connection_limit_of_one_serves_peers_one_at_a_time() {
    let port = free_loopback_port();
    let source = format!(
        r#"
import {{ HTTPRequest, HTTPResponse, HTTPServer, HTTPServerControl, HTTPServerOptions }} from std.http;
import {{ stdout }} from std.io;
fn respond(_request: HTTPRequest): HTTPResponse {{ return HTTPResponse.from_text(200, "ok"); }}
fn main(): Void {{
    match HTTPServerOptions.create(max_connections: 1, max_requests: 3, header_timeout_ms: 1500) {{
        Error(_) => stdout.println("options failed");
        Ok(options) => {{
            match HTTPServerControl.create() {{
                Error(_) => stdout.println("control failed");
                Ok(control) => serve(control, options);
            }}
        }}
    }}
}}
fn serve(control: HTTPServerControl, options: HTTPServerOptions): Void {{
    match HTTPServer.bind("tcp://127.0.0.1:{port}") {{
        Error(_) => stdout.println("bind failed");
        Ok(listener) => {{
            match HTTPServer.serve_until_shutdown(listener, control, options, respond) {{
                Ok(count) => stdout.println("served " + count.to_string());
                Error(_) => stdout.println("serving failed");
            }}
        }}
    }}
}}
"#
    );
    let child = spawn_listening_fixture("http_server_one_connection", port, &source);

    // The idle peer holds the only slot until its header deadline.
    let mut idle = connect_to_fixture(port);
    let opened = std::time::Instant::now();
    let mut clients = [connect_to_fixture(port), connect_to_fixture(port)];
    clients.iter_mut().for_each(send_get);
    for client in &mut clients {
        let response = read_until_closed(client);
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    }
    assert!(
        opened.elapsed() >= std::time::Duration::from_millis(1400),
        "a second connection was open beside the first: {:?}",
        opened.elapsed()
    );
    read_until_closed(&mut idle);

    assert_eq!(fixture_stdout(child), "served 3\n");
}

#[test]
fn bundled_https_server_completes_handshakes_independently() {
    let port = free_loopback_port();
    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let byte_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let source = format!(
        r#"
import {{ HTTPRequest, HTTPResponse, HTTPServer }} from std.http;
import {{ stdout }} from std.io;
fn respond(_request: HTTPRequest): HTTPResponse {{ return HTTPResponse.from_text(200, "ok"); }}
fn main(): Void {{
    mut cert: Array<Byte> = [{certificate}];
    mut key: Array<Byte> = [{private_key}];
    mut chain: Array<Array<Byte>> = [cert];
    match HTTPServer.bind_tls("tcp://127.0.0.1:{port}", chain, key) {{
        Error(_) => stdout.println("bind failed");
        Ok(listener) => {{
            match HTTPServer.serve_tls_many_connections(listener, 3, respond) {{
                Ok(count) => stdout.println("served " + count.to_string());
                Error(_) => stdout.println("serving failed");
            }}
        }}
    }}
}}
"#,
        certificate = byte_literal(certificate),
        private_key = byte_literal(private_key),
    );
    let child = spawn_listening_fixture("https_server_isolation", port, &source);

    // One peer never starts its handshake and one sends something else.
    let idle = connect_to_fixture(port);
    let opened = std::time::Instant::now();
    let mut plaintext = connect_to_fixture(port);
    send_get(&mut plaintext);

    let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
    let mut roots = tokio_rustls::rustls::RootCertStore::empty();
    roots
        .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
            root.to_vec(),
        ))
        .unwrap();
    let config = std::sync::Arc::new(
        tokio_rustls::rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    );
    let name =
        tokio_rustls::rustls::pki_types::ServerName::try_from("localhost".to_owned()).unwrap();
    let connection = tokio_rustls::rustls::ClientConnection::new(config, name).unwrap();
    let mut tls = tokio_rustls::rustls::StreamOwned::new(connection, connect_to_fixture(port));
    tls.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let mut status = [0; 17];
    tls.read_exact(&mut status).unwrap();
    assert_eq!(&status, b"HTTP/1.1 200 OK\r\n");
    assert!(
        opened.elapsed() < std::time::Duration::from_secs(8),
        "the request waited for the other handshakes: {:?}",
        opened.elapsed()
    );
    drop(tls);
    drop(idle);

    assert_eq!(fixture_stdout(child), "served 3\n");
}

#[test]
fn bundled_http_server_long_lived_loop_serves_until_cancelled_and_releases_listener() {
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    let source = format!(
        r#"
import {{ HTTP, HTTPRequest, HTTPResponse, HTTPServer, URL }} from std.http;
import {{ stdout }} from std.io;
fn respond(_request: HTTPRequest): HTTPResponse {{ stdout.println("handled"); return HTTPResponse.from_text(200, "ok"); }}
fn serve(endpoint: String): Void {{
    match HTTPServer.bind(endpoint) {{
        Error(_) => stdout.println("bind failed");
        Ok(listener) => {{ _ = HTTPServer.serve_forever(listener, respond); }}
    }}
}}
fn exercise_and_cancel(server_job: Job<Void>): Boolean {{
    Timer.sleep(100ms);
    match URL.parse("http://127.0.0.1:{port}/") {{
        Error(_) => stdout.println("URL invalid");
        Ok(url) => {{
            match HTTP.get(url) {{
                Error(_) => stdout.println("first request failed");
                Ok(response) => {{ stdout.println("first " + response.status_code().to_string()); _ = response.close(); }}
            }}
            match HTTP.get(url) {{
                Error(_) => stdout.println("second request failed");
                Ok(response) => {{ stdout.println("second " + response.status_code().to_string()); _ = response.close(); }}
            }}
        }}
    }}
    server_job.cancel();
    return true;
}}
fn main(): Void {{
    concurrent {{
        inmut server_job = spawn serve("tcp://127.0.0.1:{port}");
        inmut exercised: Boolean = exercise_and_cancel(server_job);
        _ = server_job;
    }}
    stdout.println("server job cancelled");
}}
"#,
        port = address.port(),
    );
    let project = workspace("http_server_pending_accept_cancel");
    let home = workspace("http_server_pending_accept_cancel_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"http.server.cancel.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\nlisten: {{ addresses: [\"{address}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();
    seed_exact_test_consent(&project, &home);
    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "handled\nfirst 200\nhandled\nsecond 200\nserver job cancelled\n"
    );
    let rebound = std::net::TcpListener::bind(address)
        .expect("cancelling the long-lived serving task must close its listener");
    drop(rebound);
}

#[test]
fn bundled_http_server_job_cancellation_stops_an_active_cooperative_handler() {
    use std::io::Read;

    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    let source = format!(
        r#"
import {{ HTTPMethod, HTTPNext, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer }} from std.http;
import {{ stdout }} from std.io;
fn slow(_request: HTTPRequest, _params: HTTPRouteParameters): HTTPResponse {{
    Timer.sleep(10000ms);
    return HTTPResponse.from_text(200, "late response");
}}
fn serve(endpoint: String): Void {{
    match HTTPServer.bind(endpoint) {{
        Error(_) => stdout.println("bind failed");
        Ok(listener) => {{
            mut router: HTTPRouter = HTTPRouter();
            _ = router.add_middleware((_request: HTTPRequest, _next: HTTPNext): HTTPResponse => {{
                Timer.sleep(10000ms);
                return HTTPResponse.from_text(200, "late middleware response");
            }});
            match router.route(HTTPMethod.Get, "/slow", slow) {{
                Error(_) => stdout.println("route failed");
                Ok(_) => router.serve(listener, 1000);
            }}
        }}
    }}
}}
fn cancel_server(server_job: Job<Void>): Boolean {{
    Timer.sleep(1000ms);
    server_job.cancel();
    return true;
}}
fn main(): Void {{
    concurrent {{
        inmut server_job = spawn serve("tcp://127.0.0.1:{port}");
        inmut cancelled: Boolean = cancel_server(server_job);
        _ = server_job;
    }}
    stdout.println("active server job cancelled");
}}
"#,
        port = address.port(),
    );
    let project = workspace("http_server_active_handler_cancel");
    let home = workspace("http_server_active_handler_cancel_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"http.server.active.cancel.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"{address}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();
    seed_exact_test_consent(&project, &home);

    let child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let client = std::thread::spawn(move || -> Result<Vec<u8>, String> {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let mut socket = loop {
            match std::net::TcpStream::connect(address) {
                Ok(socket) => break socket,
                Err(error) if std::time::Instant::now() < deadline => {
                    let _ = error;
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(error) => {
                    return Err(format!("could not connect to active HTTP server: {error}"));
                }
            }
        };
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        socket
            .write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .map_err(|error| error.to_string())?;
        let mut response = Vec::new();
        socket
            .read_to_end(&mut response)
            .map_err(|error| error.to_string())?;
        Ok(response)
    });
    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let response = client
        .join()
        .expect("active HTTP client thread should not panic")
        .unwrap();
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "active server job cancelled\n"
    );
    assert!(
        response.is_empty() || !response.starts_with(b"HTTP/1.1 200 OK"),
        "cancelling an active handler must not deliver a successful late response: {}",
        String::from_utf8_lossy(&response)
    );
    let rebound = std::net::TcpListener::bind(address)
        .expect("cancelling an active handler must release the accepted listener");
    drop(rebound);
}

#[test]
fn bundled_http2_tls_peer_disconnect_cancels_the_zirk_handler() {
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let byte_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let source = format!(
        r#"import {{ HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer }} from std.http;
import {{ stdout }} from std.io;
fn slow(_request: HTTPRequest, _params: HTTPRouteParameters): HTTPResponse {{
    try {{
        Timer.sleep(10000ms);
    }} finally {{
        stdout.println("handler finalized");
    }}
    stdout.println("handler response produced");
    return HTTPResponse.from_text(200, "late response");
}}
fn serve(endpoint: String, certificate: Array<Byte>, key: Array<Byte>): Void {{
    mut chain: Array<Array<Byte>> = [certificate];
    match HTTPServer.bind_tls(endpoint, chain, key) {{
        Error(error) => stdout.println(error.to_string());
        Ok(listener) => {{
            mut router: HTTPRouter = HTTPRouter();
            match router.route(HTTPMethod.Get, "/slow", slow) {{
                Error(_) => stdout.println("route failed");
                Ok(_) => match listener.accept() {{
                    Error(error) => stdout.println(error.to_string());
                    Ok(stream) => match router.serve_tls_many(stream, 1) {{
                        Ok(_) => stdout.println("server finished");
                        Error(error) => stdout.println(error.to_string());
                    }};
                }};
            }}
        }}
    }}
}}
fn cancel_after_peer_disconnect(server_job: Job<Void>): Boolean {{
    while !server_job.done {{ Timer.sleep(10ms); }}
    server_job.cancel();
    return true;
}}
fn main(): Void {{
    concurrent {{
        inmut::strict certificate: Array<Byte> = [{certificate}];
        inmut::strict key: Array<Byte> = [{private_key}];
        inmut server_job = spawn serve("tcp://127.0.0.1:{port}", certificate, key);
        inmut finished: Boolean = cancel_after_peer_disconnect(server_job);
        _ = server_job;
    }}
}}"#,
        port = address.port(),
        certificate = byte_literal(certificate),
        private_key = byte_literal(private_key),
    );

    let project = workspace("http2_tls_peer_disconnect_cancels_handler");
    let home = workspace("http2_tls_peer_disconnect_cancels_handler_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"http2.tls.disconnect.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"{address}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();

    seed_exact_test_consent(&project, &home);

    let mut child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start compiled HTTP/2 TLS server");

    let client = std::thread::spawn(move || -> Result<(), String> {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let socket = loop {
            match std::net::TcpStream::connect(address) {
                Ok(socket) => break socket,
                Err(error) if std::time::Instant::now() < deadline => {
                    let _ = error;
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => return Err(format!("could not connect to TLS listener: {error}")),
            }
        };
        let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
        let mut roots = tokio_rustls::rustls::RootCertStore::empty();
        roots
            .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
                root.to_vec(),
            ))
            .map_err(|error| error.to_string())?;
        let mut config = tokio_rustls::rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"h2".to_vec()];
        let connector = tokio_rustls::TlsConnector::from(std::sync::Arc::new(config));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        socket
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        runtime.block_on(async move {
            let socket =
                tokio::net::TcpStream::from_std(socket).map_err(|error| error.to_string())?;
            let name =
                tokio_rustls::rustls::pki_types::ServerName::try_from("localhost".to_owned())
                    .map_err(|error| error.to_string())?;
            let tls = connector
                .connect(name, socket)
                .await
                .map_err(|error| error.to_string())?;
            if tls.get_ref().1.alpn_protocol() != Some(b"h2") {
                return Err(format!(
                    "server did not negotiate h2: {:?}",
                    tls.get_ref().1.alpn_protocol()
                ));
            }
            let (mut sender, connection) = hyper::client::conn::http2::handshake(
                hyper_util::rt::TokioExecutor::new(),
                hyper_util::rt::TokioIo::new(tls),
            )
            .await
            .map_err(|error| error.to_string())?;
            let driver = tokio::spawn(connection);
            let request = hyper::Request::builder()
                .method("GET")
                .uri(format!("https://localhost:{}/slow", address.port()))
                .body(http_body_util::Empty::<bytes::Bytes>::new())
                .map_err(|error| error.to_string())?;
            let response = tokio::spawn(async move { sender.send_request(request).await });
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            response.abort();
            driver
                .await
                .map_err(|error| format!("HTTP/2 connection driver: {error}"))?
                .map_err(|error| error.to_string())?;
            Ok(())
        })
    });

    if let Err(error) = client.join().expect("HTTP/2 client must not panic") {
        end_program(&mut child);
        let output = child.wait_with_output().unwrap();
        panic!(
            "HTTP/2 disconnect client failed: {error}; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // The runtime may use its full five-second cooperative shutdown grace
    // after the handler has observed cancellation. Keep the process-level
    // assertion outside that bound, with room for native Windows scheduling.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if std::time::Instant::now() >= deadline {
            end_program(&mut child);
            let output = child.wait_with_output().unwrap();
            panic!(
                "HTTP/2 server did not finish after peer disconnect; stdout: {}; stderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "status: {}; stdout: {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = normalize(&String::from_utf8_lossy(&output.stdout));
    assert!(stdout.contains("handler finalized\n"), "{stdout}");
    assert!(!stdout.contains("handler response produced"), "{stdout}");
}

#[test]
fn bundled_https_server_job_cancellation_releases_pending_listener() {
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
    let bytes = |value: &[u8]| {
        value
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let source = format!(
        r#"
import {{ HTTPClient, HTTPHeaders, HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer, URL }} from std.http;
import {{ stdout }} from std.io;
fn respond(_request: HTTPRequest, _params: HTTPRouteParameters): HTTPResponse {{ stdout.println("handled"); return HTTPResponse.from_text(200, "ok"); }}
fn fetch(url: URL, roots: Array<Array<Byte>>, label: String): Void {{
    match HTTPClient.create_with_trust_roots(roots) {{
        Error(_) => stdout.println(label + " client failed");
        Ok(client) => {{
            mut empty: Array<Byte> = [];
            match client.request(HTTPMethod.Get, url, empty, HTTPHeaders.create()) {{
                Error(_) => stdout.println(label + " request failed");
                Ok(response) => {{ stdout.println(label + " " + response.status_code().to_string()); _ = response.close(); }}
            }}
            _ = client.close();
        }}
    }}
}}
fn serve(endpoint: String, certificate: Array<Byte>, private_key: Array<Byte>): Void {{
    match HTTPServer.bind_tls(endpoint, [certificate], private_key) {{
        Error(error) => stdout.println(error.to_string());
        Ok(listener) => {{
            mut router: HTTPRouter = HTTPRouter();
            _ = router.route(HTTPMethod.Get, "/", respond);
            _ = router.serve_tls_forever(listener);
        }}
    }}
}}
fn exercise_tls_and_cancel(server_job: Job<Void>): Boolean {{
    Timer.sleep(100ms);
    match URL.parse("https://127.0.0.1:{port}/") {{
        Error(_) => stdout.println("TLS URL invalid");
        Ok(url) => {{
            mut roots: Array<Array<Byte>> = [[{root}]];
            fetch(url, roots, "first");
            fetch(url, roots, "second");
        }}
    }}
    server_job.cancel();
    return true;
}}
fn main(): Void {{
    concurrent {{
        inmut server_job = spawn serve(
            "tcp://127.0.0.1:{port}",
            [{certificate}],
            [{private_key}],
        );
        inmut exercised: Boolean = exercise_tls_and_cancel(server_job);
        _ = server_job;
    }}
    stdout.println("TLS server job cancelled");
}}
"#,
        port = address.port(),
        certificate = bytes(certificate),
        private_key = bytes(private_key),
        root = bytes(root),
    );
    let project = workspace("https_server_pending_accept_cancel");
    let home = workspace("https_server_pending_accept_cancel_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"https.server.cancel.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"https://127.0.0.1:{}\"]; during: runtime; }}\nlisten: {{ addresses: [\"{address}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();
    seed_exact_test_consent(&project, &home);
    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "handled\nfirst 200\nhandled\nsecond 200\nTLS server job cancelled\n"
    );
    let rebound = std::net::TcpListener::bind(address)
        .expect("cancelling TLS serve during accept must close its listener");
    drop(rebound);
}

#[test]
fn bundled_http2_tls_disconnect_cancels_only_one_sibling_handler() {
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);

    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let byte_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let source = format!(
        r#"import {{ TLSListener }} from std.net::tls;
import {{ HTTPResponse, HTTPRouter, HTTPServer }} from std.http;
import {{ stdout }} from std.io;
share class ProviderDescriptor {{ construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {{}} }}
share class RouteDescriptor {{ construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {{}} }}
share class RouteParameterDescriptor {{ construct(public parameter: String, public position: String, public label: String, public type_name: String, public binding: String, public key: String, public validators: Array<String>) {{}} }}
share fn no_strings(): Array<String> {{ return []; }}
share fn dec Provide(token: String, scope: String, dependencies: Array<String>) {{ function(target) {{ match target.transform {{ Augment(builder) => {{ builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, dependencies)); }} _ => {{}} }} }} }}
share fn dec Route(path: String) {{ function(target) {{ match target.transform {{ Augment(builder) => {{ builder.emit_metadata("route", RouteDescriptor("GET", path, target.name, "HTTPResponse", "text/plain")); }} _ => {{}} }} }} }}
share fn dec Inject() {{ parameter(target) {{ match target.transform {{ Augment(builder) => {{ builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, target.position, target.name, target.type_name, "dependency", "", no_strings())); }} _ => {{}} }} }} }}
share class RequestStats implements Resource<Error> {{
    private mut active: Int32;
    private mut maximum: Int32;
    private mut closed: Boolean;
    construct() {{ this.active = 0; this.maximum = 0; this.closed = false; }}
    enter(): Void {{
        this.active += 1;
        if this.active > this.maximum {{ this.maximum = this.active; stdout.println("max-active " + this.maximum.to_string()); }}
    }}
    leave(): Void {{ this.active -= 1; }}
    max_active(): Int32 {{ return this.maximum; }}
    private nothing(): Void {{ return; }}
    close(): Result<Void, Error> {{ if !this.closed {{ this.closed = true; stdout.println("application-closed"); }} return Ok(this.nothing()); }}
    is_closed(): Boolean {{ return this.closed; }}
}}
share class MarkerResource implements Resource<Error> {{
    private inmut stats: RequestStats;
    private mut closed: Boolean;
    construct(stats: RequestStats) {{ this.stats = stats; this.closed = false; }}
    private nothing(): Void {{ return; }}
    close(): Result<Void, Error> {{ if !this.closed {{ this.closed = true; stdout.println("application-marker-closed"); }} return Ok(this.nothing()); }}
    is_closed(): Boolean {{ return this.closed; }}
}}
share class RequestService implements Resource<Error> {{
    private inmut stats: RequestStats;
    private mut closed: Boolean;
    construct(stats: RequestStats) {{ this.stats = stats; this.closed = false; }}
    enter(): Void {{ this.stats.enter(); }}
    leave(): Void {{ if !this.closed {{ this.closed = true; this.stats.leave(); stdout.println("request-closed"); }} }}
    max_active(): Int32 {{ return this.stats.max_active(); }}
    private nothing(): Void {{ return; }}
    close(): Result<Void, Error> {{ this.leave(); return Ok(this.nothing()); }}
    is_closed(): Boolean {{ return this.closed; }}
}}
@Provide("RequestStats", "application", no_strings()) share fn make_request_stats(): RequestStats {{ return RequestStats(); }}
@Provide("ApplicationMarker", "application", ["RequestStats"]) share fn make_marker_resource(stats: RequestStats): MarkerResource {{ return MarkerResource(stats); }}
@Provide("RequestService", "request", ["RequestStats"]) share fn make_request_service(stats: RequestStats): RequestService {{ return RequestService(stats); }}
@Route("/ping/one") share fn first_request(@Inject service: RequestService): HTTPResponse {{
    service.enter();
    Timer.sleep(10000ms);
    return HTTPResponse.from_text(200, "slow");
}}
@Route("/ping/two") share fn second_request(@Inject service: RequestService): HTTPResponse {{
    service.enter();
    Timer.sleep(100ms);
    return HTTPResponse.from_text(200, "h2 " + service.max_active().to_string());
}}
fn main(): Void {{
    mut cert: Array<Byte> = [{certificate}];
    mut key: Array<Byte> = [{private_key}];
    mut chain: Array<Array<Byte>> = [cert];
    match HTTPServer.bind_tls("tcp://127.0.0.1:{port}", chain, key) {{
        Error(error) => stdout.println(error.to_string());
        Ok(listener) => {{
            stdout.println("ready");
            mut router: HTTPRouter = HTTPRouter();
            match router.register_route_table(_zirk_framework_routes_create()) {{
                Error(_) => stdout.println("route registration failed");
                Ok(_) => match listener.accept() {{
                    Error(error) => stdout.println(error.to_string());
                    Ok(stream) => match router.serve_tls_many(stream, 2) {{
                        Ok(_) => stdout.println("served");
                        Error(error) => stdout.println(error.to_string());
                    }};
                }};
            }}
        }}
    }}
}}"#,
        certificate = byte_literal(certificate),
        private_key = byte_literal(private_key),
    );

    let project = workspace("approved_std_http2_tls_server");
    let home = workspace("approved_std_http2_tls_server_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http2.tls.server.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"127.0.0.1:{port}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();

    seed_exact_test_consent(&project, &home);

    let mut child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start compiled Zirk HTTP/2 server");
    let client = std::thread::spawn(move || -> Result<(u16, String), String> {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let socket = loop {
            match std::net::TcpStream::connect(("127.0.0.1", port)) {
                Ok(socket) => break socket,
                Err(error) if std::time::Instant::now() < deadline => {
                    let _ = error;
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => return Err(format!("could not connect to HTTP/2 listener: {error}")),
            }
        };
        let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
        let mut roots = tokio_rustls::rustls::RootCertStore::empty();
        roots
            .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
                root.to_vec(),
            ))
            .map_err(|error| error.to_string())?;
        let mut config = tokio_rustls::rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"h2".to_vec()];
        let connector = tokio_rustls::TlsConnector::from(std::sync::Arc::new(config));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        socket
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        runtime.block_on(async move {
            let socket =
                tokio::net::TcpStream::from_std(socket).map_err(|error| error.to_string())?;
            let name =
                tokio_rustls::rustls::pki_types::ServerName::try_from("localhost".to_owned())
                    .map_err(|error| error.to_string())?;
            let tls = connector
                .connect(name, socket)
                .await
                .map_err(|error| error.to_string())?;
            if tls.get_ref().1.alpn_protocol() != Some(b"h2") {
                return Err(format!(
                    "server did not negotiate h2: {:?}",
                    tls.get_ref().1.alpn_protocol()
                ));
            }
            let (sender, connection) = hyper::client::conn::http2::handshake(
                hyper_util::rt::TokioExecutor::new(),
                hyper_util::rt::TokioIo::new(tls),
            )
            .await
            .map_err(|error| error.to_string())?;
            let driver = tokio::spawn(connection);
            let make_request = |id: &str| -> Result<_, String> {
                hyper::Request::builder()
                    .method("GET")
                    .uri(format!("https://localhost:{port}/ping/{id}"))
                    .body(http_body_util::Empty::<bytes::Bytes>::new())
                    .map_err(|error| error.to_string())
            };
            let mut sender_one = sender.clone();
            let mut sender_two = sender.clone();
            let first_request = make_request("one")?;
            let second_request = make_request("two")?;
            let first_task =
                tokio::spawn(async move { sender_one.send_request(first_request).await });
            let second_task =
                tokio::spawn(async move { sender_two.send_request(second_request).await });
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            first_task.abort();
            let _ = first_task.await;
            let second = tokio::time::timeout(std::time::Duration::from_secs(5), second_task)
                .await
                .map_err(|error| format!("sibling stream timed out: {error}"))?
                .map_err(|error| format!("second stream task: {error}"))?
                .map_err(|error| format!("send second stream: {error}"))?;
            let status = second.status().as_u16();
            let body = http_body_util::BodyExt::collect(second.into_body())
                .await
                .map_err(|error| format!("collect {status}: {error}"))?
                .to_bytes();
            let result = (
                status,
                String::from_utf8(body.to_vec()).map_err(|error| error.to_string())?,
            );
            driver.abort();
            Ok(result)
        })
    });

    let result = client
        .join()
        .expect("HTTP/2 client thread should not panic");
    if let Err(error) = result {
        end_program(&mut child);
        let output = child.wait_with_output().unwrap();
        panic!(
            "public HTTP/2 request failed: {error}; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let response = result.unwrap();
    assert_eq!(response, (200, "h2 2".to_owned()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if std::time::Instant::now() >= deadline {
            end_program(&mut child);
            let output = child.wait_with_output().unwrap();
            panic!(
                "HTTP/2 server did not finish after sibling completion; stdout: {}; stderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "status: {}; stdout: {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = normalize(&String::from_utf8_lossy(&output.stdout));
    assert!(
        stdout.contains("served\n"),
        "stdout: {stdout}; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("max-active 2\n"),
        "HTTP/2 handlers did not overlap:\n{stdout}"
    );
    assert_eq!(
        stdout.matches("request-closed\n").count(),
        2,
        "each request resource must close once, including the disconnected sibling:\n{stdout}"
    );
    assert_eq!(
        stdout.matches("application-marker-closed\n").count(),
        1,
        "application resource cleanup must run once:\n{stdout}"
    );
    assert_eq!(
        stdout.matches("application-closed\n").count(),
        1,
        "shared application scope must close once across route entries:\n{stdout}"
    );
    assert!(
        stdout.find("application-marker-closed\n") < stdout.find("application-closed\n"),
        "application resources must close in reverse successful construction order:\n{stdout}"
    );
}

#[test]
fn bundled_http2_websocket_server_accepts_extended_connect_and_echoes_messages() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message, protocol::Role};

    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);
    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let byte_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let source = format!(
        r#"import {{ HTTPError, HTTPServer, HTTPWebSocket, HTTPWebSocketMessage }} from std.http;
import {{ TLSListener }} from std.net::tls;
import {{ stdout }} from std.io;
fn ignore(): Void {{ return; }}
fn echo(socket: HTTPWebSocket, value: String): Void {{
    _ = socket.send(HTTPWebSocketMessage.Text("h2:" + value));
}}
fn process(socket: HTTPWebSocket, message: HTTPWebSocketMessage): Void {{
    match message {{
        HTTPWebSocketMessage.Text(value) => echo(socket, value);
        _ => ignore();
    }};
}}
fn handle(socket: HTTPWebSocket): Void {{
    match socket.receive() {{
        Ok(message) => process(socket, message);
        Error(_) => ignore();
    }}
    match socket.receive() {{
        Ok(message) => process(socket, message);
        Error(_) => ignore();
    }}
}}
fn main(): Void {{
    mut cert: Array<Byte> = [{certificate}];
    mut key: Array<Byte> = [{private_key}];
    mut chain: Array<Array<Byte>> = [cert];
    mut origins: List<String> = List(); origins.add("https://app.example");
    mut protocols: List<String> = List(); protocols.add("zirk.v2");
    match HTTPServer.bind_tls("tcp://127.0.0.1:{port}", chain, key) {{
        Error(error) => stdout.println(error.to_string());
        Ok(listener) => match listener.accept() {{
            Error(_) => stdout.println("accept failed");
            Ok(stream) => match HTTPServer.serve_tls_websocket_once(stream, "/socket", origins, protocols, 1, handle) {{
                Ok(_) => stdout.println("served");
                Error(error) => stdout.println("server-error:" + error.to_string());
            }};
        }};
    }}
}}"#,
        certificate = byte_literal(certificate),
        private_key = byte_literal(private_key),
    );
    let project = workspace("approved_std_http2_websocket_server");
    let home = workspace("approved_std_http2_websocket_server_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http2.websocket.server.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"127.0.0.1:{port}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();

    seed_exact_test_consent(&project, &home);

    let mut child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let client = std::thread::spawn(move || -> Result<(u16, String), String> {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let socket = loop {
            match std::net::TcpStream::connect(("127.0.0.1", port)) {
                Ok(socket) => break socket,
                Err(error) if std::time::Instant::now() < deadline => {
                    let _ = error;
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => {
                    return Err(format!(
                        "could not connect to HTTP/2 WebSocket listener: {error}"
                    ));
                }
            }
        };
        let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
        let mut roots = tokio_rustls::rustls::RootCertStore::empty();
        roots
            .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
                root.to_vec(),
            ))
            .map_err(|error| error.to_string())?;
        let mut config = tokio_rustls::rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"h2".to_vec()];
        let connector = tokio_rustls::TlsConnector::from(std::sync::Arc::new(config));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        socket
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        runtime.block_on(async move {
            let socket =
                tokio::net::TcpStream::from_std(socket).map_err(|error| error.to_string())?;
            let name =
                tokio_rustls::rustls::pki_types::ServerName::try_from("localhost".to_owned())
                    .map_err(|error| error.to_string())?;
            let tls = connector
                .connect(name, socket)
                .await
                .map_err(|error| error.to_string())?;
            if tls.get_ref().1.alpn_protocol() != Some(b"h2") {
                return Err(format!(
                    "server did not negotiate h2: {:?}",
                    tls.get_ref().1.alpn_protocol()
                ));
            }
            let (mut sender, connection) = hyper::client::conn::http2::handshake(
                hyper_util::rt::TokioExecutor::new(),
                hyper_util::rt::TokioIo::new(tls),
            )
            .await
            .map_err(|error| error.to_string())?;
            let driver = tokio::spawn(connection);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let mut request = hyper::Request::builder()
                .method(http::Method::CONNECT)
                .uri(format!("https://localhost:{port}/socket"))
                .header("origin", "https://app.example")
                .header("sec-websocket-protocol", "zirk.v2")
                .body(http_body_util::Empty::<bytes::Bytes>::new())
                .map_err(|error| error.to_string())?;
            request
                .extensions_mut()
                .insert(hyper::ext::Protocol::from_static("websocket"));
            let mut response = sender
                .send_request(request)
                .await
                .map_err(|error| format!("send CONNECT: {error}"))?;
            if response.status() != http::StatusCode::OK {
                return Err(format!("unexpected CONNECT status: {}", response.status()));
            }
            if response
                .headers()
                .get("sec-websocket-protocol")
                .and_then(|value| value.to_str().ok())
                != Some("zirk.v2")
            {
                return Err("server did not select the offered subprotocol".to_owned());
            }
            let upgraded = hyper::upgrade::on(&mut response)
                .await
                .map_err(|error| format!("await CONNECT upgrade: {error}"))?;
            let io = hyper_util::rt::TokioIo::new(upgraded);
            let mut websocket =
                tokio_tungstenite::WebSocketStream::from_raw_socket(io, Role::Client, None).await;
            websocket
                .send(Message::Text("hello".into()))
                .await
                .map_err(|error| format!("send WebSocket frame: {error}"))?;
            let message = tokio::time::timeout(std::time::Duration::from_secs(5), websocket.next())
                .await
                .map_err(|_| "WebSocket echo timed out".to_owned())?
                .ok_or_else(|| "WebSocket closed before echo".to_owned())?
                .map_err(|error| format!("receive WebSocket echo: {error}"))?;
            let Message::Text(text) = message else {
                return Err(format!("unexpected WebSocket frame: {message:?}"));
            };
            websocket
                .close(None)
                .await
                .map_err(|error| error.to_string())?;
            let close = tokio::time::timeout(std::time::Duration::from_secs(5), websocket.next())
                .await
                .map_err(|_| "WebSocket close handshake timed out".to_owned())?;
            if !matches!(close, Some(Ok(Message::Close(_)))) {
                return Err(format!(
                    "expected WebSocket close reply, received {close:?}"
                ));
            }
            drop(websocket);
            drop(sender);
            tokio::time::timeout(std::time::Duration::from_secs(5), driver)
                .await
                .map_err(|_| "HTTP/2 connection shutdown timed out".to_owned())?
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())?;
            Ok((200, text.to_string()))
        })
    });

    let result = client
        .join()
        .expect("HTTP/2 WebSocket peer should not panic");
    if let Err(error) = result {
        end_program(&mut child);
        let output = child.wait_with_output().unwrap();
        panic!(
            "HTTP/2 WebSocket exchange failed: {error}; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert_eq!(result.unwrap(), (200, "h2:hello".to_owned()));
    let output = wait_within_limit(child).unwrap();
    assert!(
        output.status.success(),
        "status: {}; stdout: {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "served\n",
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn bundled_std_net_tls_client_uses_approved_origin_and_tls_handshake() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let origin = format!("https://127.0.0.1:{}", address.port());
    let server = std::thread::spawn(move || {
        use std::io::Read;
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let mut record = [0; 5];
        stream.read_exact(&mut record).unwrap();
        assert_eq!(record[0], 0x16, "client must start a TLS handshake");
    });

    let project = workspace("approved_std_net_tls");
    let home = workspace("approved_std_net_tls_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.net.tls.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"{origin}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ TLSReadResult, TLSError, TLSResourceError, TLSStream }} from std.net::tls;\n\
             import {{ stdout }} from std.io;\n\
             fn tls_read(stream: TLSStream): TLSReadResult<Array<Byte>> {{ return stream.read(8); }}\n\
             fn tls_write(stream: TLSStream, bytes: Array<Byte>): Result<Void, TLSError> {{ return stream.write_all(bytes); }}\n\
             fn tls_shutdown(stream: TLSStream): Result<Void, TLSError> {{ return stream.shutdown(); }}\n\
             fn tls_close(stream: TLSStream): Result<Void, TLSResourceError> {{ return stream.close(); }}\n\
             fn main(): Void {{\n\
                 match TLSStream.connect(\"{origin}\") {{\n\
                     Ok(_) => stdout.println(\"unexpected handshake success\");\n\
                     Error(_) => stdout.println(\"TLS handshake rejected\");\n\
                 }};\n\
             }}"
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved std.net TLS client");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "TLS handshake rejected\n"
    );
    server.join().unwrap();
}

#[test]
fn bundled_std_net_tcp_stream_runs_an_approved_loopback_exchange() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 4];
        std::io::Read::read_exact(&mut stream, &mut request).unwrap();
        assert_eq!(&request, b"ping");
        std::io::Write::write_all(&mut stream, b"pong").unwrap();
        let mut trailing = Vec::new();
        std::io::Read::read_to_end(&mut stream, &mut trailing).unwrap();
        assert!(trailing.is_empty());
    });

    let project = workspace("approved_std_net_tcp");
    let home = workspace("approved_std_net_tcp_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.net.tcp.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"tcp://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ TCPStream }} from std.net::tcp;\n\
             import {{ stdout }} from std.io;\n\
             fn main(): Void {{\n\
                 mut payload = [0x70 as UInt8, 0x69 as UInt8, 0x6e as UInt8, 0x67 as UInt8];\n\
                 match TCPStream.connect(\"tcp://127.0.0.1:{}\") with stream {{\n\
                     Ok(stream) => {{\n\
                         match stream.peer_address() {{\n\
                             Ok(peer) => stdout.println(peer);\n\
                             Error(_) => stdout.println(\"peer address failed\");\n\
                         }}\n\
                         match stream.read(0 as UInt64) {{\n\
                             TCPReadResult.Value(bytes) => {{\n\
                                 if bytes.length == 0 {{ stdout.println(\"empty read\"); }}\n\
                                 else {{ stdout.println(\"empty read returned data\"); }}\n\
                             }}\n\
                             TCPReadResult.End => stdout.println(\"empty read treated as EOF\");\n\
                             TCPReadResult.Error(_) => stdout.println(\"empty read failed\");\n\
                         }}\n\
                         match stream.write_all(payload) {{ Ok(_) => {{ }} Error(_) => stdout.println(\"write failed\"); }}\n\
                         match stream.read(4 as UInt64) {{\n\
                             TCPReadResult.Value(_) => stdout.println(\"read\");\n\
                             TCPReadResult.End => stdout.println(\"end\");\n\
                             TCPReadResult.Error(_) => stdout.println(\"read failed\");\n\
                         }}\n\
                     }}\n\
                     Error(_) => stdout.println(\"connect failed\");\n\
                 }}\n\
                 stdout.println(\"finished\");\n\
             }}",
            address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved std.net TCP program");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let expected_peer = address.to_string();
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        format!("{expected_peer}\nempty read\nread\nfinished\n")
    );
    server.join().unwrap();
}

#[test]
fn bundled_std_net_udp_socket_runs_an_approved_loopback_exchange() {
    let server = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    server.set_read_timeout(Some(STARTUP_TIMEOUT)).unwrap();
    let address = server.local_addr().unwrap();
    let server_thread = std::thread::spawn(move || {
        let mut request = [0; 8];
        let (length, sender) = server.recv_from(&mut request).unwrap();
        assert_eq!(&request[..length], b"ping");
        server.send_to(b"pong", sender).unwrap();
    });

    let project = workspace("approved_std_net_udp");
    let home = workspace("approved_std_net_udp_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.net.udp.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nudp_send: {{ destinations: [\"udp://{address}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        format!(
            "import {{ UDPDatagram, UDPSocket }} from std.net::udp;\n\
             import {{ stdout }} from std.io;\n\
             fn main(): Void {{\n\
             match UDPSocket.connect(\"udp://{address}\") {{\n\
                 Ok(socket) => {{\n\
                     match socket.local_address() {{\n\
                         Ok(local) => stdout.println(local);\n\
                         Error(error) => stdout.println(error.to_string());\n\
                     }}\n\
                     match socket.send([112 as Byte, 105 as Byte, 110 as Byte, 103 as Byte]) {{\n\
                         Ok(count) => {{\n\
                             stdout.println(count.to_string());\n\
                             match socket.receive(8 as UInt64) {{\n\
                                 Ok(datagram) => {{\n\
                                     stdout.println(datagram.peer());\n\
                                     stdout.println(datagram.bytes().length.to_string());\n\
                                 }}\n\
                                 Error(error) => stdout.println(error.to_string());\n\
                             }}\n\
                         }}\n\
                         Error(error) => stdout.println(error.to_string());\n\
                     }}\n\
                     _ = socket.close();\n\
                 }}\n\
                 Error(error) => stdout.println(error.to_string());\n\
             }}\n\
             }}"
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved std.net UDP program");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let output = normalize(&String::from_utf8_lossy(&run.stdout));
    let mut lines = output.lines();
    let local = lines.next().expect("UDP local address");
    assert!(local.starts_with("udp://127.0.0.1:"), "{local}");
    assert!(local.rsplit_once(':').unwrap().1.parse::<u16>().unwrap() > 0);
    assert_eq!(lines.next(), Some("4"));
    assert_eq!(lines.next(), Some(format!("udp://{address}").as_str()));
    assert_eq!(lines.next(), Some("4"));
    assert_eq!(lines.next(), None);
    server_thread.join().unwrap();
}

#[test]
fn bundled_std_net_udp_bound_socket_uses_separate_listen_and_send_grants() {
    use std::io::{BufRead, BufReader, Read};

    let reserved = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let local = reserved.local_addr().unwrap();
    drop(reserved);
    let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    sender
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let sender_address = sender.local_addr().unwrap();

    let project = workspace("approved_std_net_udp_bound");
    let home = workspace("approved_std_net_udp_bound_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.net.udp.bound.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nudp_send: {{ destinations: [\"udp://{sender_address}\"]; during: runtime; }}\nudp_listen: {{ addresses: [\"{local}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ UDPSocket }} from std.net::udp;\n\
             import {{ stdout }} from std.io;\n\
             fn main(): Void {{\n\
                 match UDPSocket.bind(\"udp://{local}\") {{\n\
                     Ok(socket) => {{\n\
                         stdout.println(\"ready\");\n\
                         match socket.receive(8 as UInt64) {{\n\
                             Ok(datagram) => {{\n\
                                 stdout.println(datagram.peer());\n\
                                 stdout.println(datagram.bytes().length.to_string());\n\
                                 match socket.join_multicast(\"239.1.2.3\") {{\n\
                                     Ok(_) => stdout.println(\"unexpected multicast membership\");\n\
                                     Error(error) => stdout.println(error.message());\n\
                                 }}\n\
                                 match socket.leave_multicast(\"239.1.2.3\") {{\n\
                                     Ok(_) => stdout.println(\"unexpected multicast leave\");\n\
                                     Error(error) => stdout.println(error.message());\n\
                                 }}\n\
                                 match socket.send_broadcast([112 as Byte], \"udp://255.255.255.255:9000\") {{\n\
                                     Ok(_) => stdout.println(\"unexpected broadcast send\");\n\
                                     Error(error) => stdout.println(error.to_string());\n\
                                 }}\n\
                                 match socket.send_multicast([112 as Byte], \"udp://239.1.2.3:9000\") {{\n\
                                     Ok(_) => stdout.println(\"unexpected multicast send\");\n\
                                     Error(error) => stdout.println(error.to_string());\n\
                                 }}\n\
                                 match socket.send_to([112 as Byte, 111 as Byte, 110 as Byte, 103 as Byte], datagram.peer()) {{\n\
                                     Ok(count) => stdout.println(count.to_string());\n\
                                     Error(error) => stdout.println(error.to_string());\n\
                                 }}\n\
                             }}\n\
                             Error(error) => stdout.println(error.to_string());\n\
                         }}\n\
                         _ = socket.close();\n\
                     }}\n\
                     Error(error) => stdout.println(error.to_string());\n\
                 }}\n\
             }}"
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let mut run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start approved bound UDP program");
    let mut output = BufReader::new(run.stdout.take().unwrap());
    let mut ready = String::new();
    output.read_line(&mut ready).unwrap();
    assert_eq!(normalize(&ready), "ready\n");
    sender.send_to(b"ping", local).unwrap();
    let mut response = [0; 8];
    let (length, peer) = sender.recv_from(&mut response).unwrap();
    assert_eq!(&response[..length], b"pong");
    assert_eq!(peer, local);

    let mut remaining = String::new();
    output.read_to_string(&mut remaining).unwrap();
    let status = wait_within_limit(run).unwrap();
    assert!(
        status.status.success(),
        "stdout: {remaining}\nstderr: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    assert_eq!(
        normalize(&remaining),
        format!(
            "udp://{sender_address}\n4\nPermissionDenied\nPermissionDenied\nPermissionDenied\nPermissionDenied\n4\n"
        )
    );
}

#[test]
fn bundled_std_net_dns_resolves_only_an_approved_origin() {
    let project = workspace("approved_std_net_dns");
    let home = workspace("approved_std_net_dns_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project \"std.net.dns.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {\nnetwork {\nconnect: { origins: [\"tcp://127.0.0.1:80\", \"tcp://localhost:80\"]; during: runtime; }\n}\n}\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        "import { DNS, DNSError } from std.net::dns;\n\
         import { stdout } from std.io;\n\
         fn main(): Void {\n\
             match DNS.resolve(\"tcp://127.0.0.1:80\") {\n\
                 Ok(addresses) => { for address in addresses { stdout.println(address); } }\n\
                 Error(_) => stdout.println(\"resolution failed\");\n\
             };\n\
             match DNS.resolve(\"tcp://localhost:80\") {\n\
                 Ok(_) => stdout.println(\"unexpected private result\");\n\
                 Error(_) => stdout.println(\"hostname private addresses rejected\");\n\
             };\n\
         }",
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved std.net DNS program");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "127.0.0.1\nhostname private addresses rejected\n"
    );
}

#[test]
fn bundled_std_net_tcp_listener_accepts_only_with_listen_authority() {
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = probe.local_addr().unwrap();
    drop(probe);

    let project = workspace("approved_std_net_listener");
    let home = workspace("approved_std_net_listener_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.net.listener.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { network.listen; }\n",
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ TCPListener }} from std.net::tcp;\n\
             import {{ stdout }} from std.io;\n\
             fn main(): Void {{\n\
                 match TCPListener.bind(\"tcp://127.0.0.1:{}\") with listener {{\n\
                     Ok(listener) => {{\n\
                         match listener.accept() with stream {{\n\
                             Ok(stream) => {{\n\
                                 mut payload = [0x70 as UInt8, 0x69 as UInt8, 0x6e as UInt8, 0x67 as UInt8];\n\
                                 match stream.write_all(payload) {{ Ok(_) => {{ }} Error(_) => stdout.println(\"write failed\"); }}\n\
                                 stdout.println(\"accepted\");\n\
                             }}\n\
                             Error(_) => stdout.println(\"accept failed\");\n\
                         }}\n\
                     }}\n\
                     Error(_) => stdout.println(\"listen failed\");\n\
                 }}\n\
                 stdout.println(\"finished\");\n\
             }}",
            address.port()
        ),
    )
    .unwrap();

    let denied_run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run listener without listen approval");
    assert!(
        denied_run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&denied_run.stdout),
        String::from_utf8_lossy(&denied_run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&denied_run.stdout)),
        "listen failed\nfinished\n"
    );

    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
            network_listen: [format!("127.0.0.1:{}", address.port())].into(),
            ..Default::default()
        }),
    );

    let address_for_client = address;
    let client = std::thread::spawn(move || {
        let mut stream = None;
        for _ in 0..LOOPBACK_CONNECT_ATTEMPTS {
            if let Ok(connected) = std::net::TcpStream::connect(address_for_client) {
                stream = Some(connected);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let mut stream = stream.expect("Zirk TCP listener should accept loopback client");
        let mut request = [0; 4];
        std::io::Read::read_exact(&mut stream, &mut request).unwrap();
        assert_eq!(&request, b"ping");
        let mut response = Vec::new();
        std::io::Read::read_to_end(&mut stream, &mut response).unwrap();
        assert!(response.is_empty());
    });

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved std.net listener program");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "accepted\nfinished\n"
    );
    client.join().unwrap();
}

#[test]
fn capturing_callable_passed_through_a_function_parameter_executes() {
    let output = crate_of(
        "capturing_callable_forwarding",
        &[(
            "main.zrk",
            "import { stdout } from std.io;\n\
             fn invoke(callback: Fn() => Int32): Int32 { return callback(); }\n\
             fn forward(callback: Fn() => Int32): Int32 { return invoke(callback); }\n\
             fn main(): Void { inmut captured: Int32 = 17; stdout.println(forward((): Int32 => captured)); }",
        )],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "17\n");
}

#[test]
fn nominal_dynamic_type_test_preserves_and_checks_the_runtime_tag() {
    let output = crate_of(
        "dynamic_nominal_type_test",
        &[(
            "main.zrk",
            "import { stdout } from std.io;\n\
             class Box { }\n\
             class Other { }\n\
             fn inspect(value: Dynamic): Void {\n\
                 if value is Box { stdout.println(\"box\"); } else { stdout.println(\"not-box\"); }\n\
                 if value is Other { stdout.println(\"other\"); } else { stdout.println(\"not-other\"); }\n\
                 if (value as? Box) != null { mut box_value: Box = value; stdout.println(\"cast-box\"); }\n\
             }\n\
             fn main(): Void { inspect(Box()); }",
        )],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "box\nnot-other\ncast-box\n");
}

#[test]
fn captured_http_style_handler_survives_list_storage() {
    let output = crate_of(
        "captured_handler_list_storage",
        &[(
            "main.zrk",
            "import { stdout } from std.io;\n\
             share class HandlerBox {\n\
                 private inmut handler: Fn(Int32) => Int32;\n\
                 construct(handler: Fn(Int32) => Int32) { this.handler = handler; }\n\
                 invoke(value: Int32): Int32 { mut callback: Fn(Int32) => Int32 = this.handler; return callback(value); }\n\
             }\n\
             fn main(): Void {\n\
                 inmut route_offset: Int32 = 41;\n\
                 mut handlers: List<HandlerBox> = List();\n\
                 handlers.add(HandlerBox((value: Int32): Int32 => value + route_offset));\n\
                 stdout.println(handlers[0].invoke(1));\n\
             }",
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "42\n");
}

#[test]
fn bundled_http_server_sse_stream_emits_configured_heartbeats() {
    use std::io::Read;
    use std::net::TcpStream;
    use std::time::{Duration, Instant};

    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = probe.local_addr().unwrap();
    drop(probe);
    let project = workspace("http_server_sse_heartbeat");
    let home = workspace("http_server_sse_heartbeat_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.sse.heartbeat.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match HTTPResponse.from_sse_stream((index: UInt64): Array<Byte> => {{ mut empty: Array<Byte> = Array(0); return empty; }}, 999) {{
        Error(error) => stdout.println(error.to_string());
        Ok(_) => stdout.println("invalid heartbeat accepted");
    }}
    match HTTPResponse.from_sse_stream((index: UInt64): Array<Byte> => {{ mut empty: Array<Byte> = Array(0); return empty; }}, 3600001) {{
        Error(error) => stdout.println(error.to_string());
        Ok(_) => stdout.println("oversized heartbeat accepted");
    }}
    match HTTPServer.bind("tcp://127.0.0.1:{port}") {{
        Error(_) => stdout.println("listen failed");
        Ok(listener) => {{
            mut router: HTTPRouter = HTTPRouter();
            _ = router.route(HTTPMethod.Get, "/events", (request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse => {{
                return match HTTPResponse.from_sse_stream((index: UInt64): Array<Byte> => match index as Int32 {{
                    0 => [100 as Byte, 97 as Byte, 116 as Byte, 97 as Byte, 58 as Byte, 32 as Byte, 102 as Byte, 105 as Byte, 114 as Byte, 115 as Byte, 116 as Byte, 10 as Byte, 10 as Byte];
                    1 => {{ Timer.sleep(1600ms); [100 as Byte, 97 as Byte, 116 as Byte, 97 as Byte, 58 as Byte, 32 as Byte, 115 as Byte, 101 as Byte, 99 as Byte, 111 as Byte, 110 as Byte, 100 as Byte, 10 as Byte, 10 as Byte]; }}
                    _ => {{ mut empty: Array<Byte> = Array(0); empty; }};
                }}, 1000) {{
                    Error(error) => {{ stdout.println(error.to_string()); mut empty: Array<Byte> = Array(0); HTTPResponse.from_bytes(500, empty); }}
                    Ok(response) => response;
                }};
            }});
            _ = router.route(HTTPMethod.Get, "/quiet", (request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse => {{
                return match HTTPResponse.from_sse_stream((index: UInt64): Array<Byte> => match index as Int32 {{
                    0 => [100 as Byte, 97 as Byte, 116 as Byte, 97 as Byte, 58 as Byte, 32 as Byte, 113 as Byte, 117 as Byte, 105 as Byte, 101 as Byte, 116 as Byte, 10 as Byte, 10 as Byte];
                    _ => {{ mut empty: Array<Byte> = Array(0); empty; }};
                }}) {{
                    Error(_) => {{ mut empty: Array<Byte> = Array(0); HTTPResponse.from_bytes(500, empty); }}
                    Ok(response) => response;
                }};
            }});
            _ = router.serve_and_close(listener, 2);
        }}
    }}
}}"#,
            port = address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let mut server = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start SSE server");
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let mut client = loop {
        match TcpStream::connect(address) {
            Ok(stream) => break stream,
            Err(error) if Instant::now() < deadline => {
                if server.try_wait().unwrap().is_some() {
                    let output = server.wait_with_output().unwrap();
                    panic!(
                        "SSE server exited before listening: stdout={} stderr={}",
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
                let _ = error;
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) => panic!("SSE server did not start before deadline: {error}"),
        }
    };
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    client
        .write_all(b"GET /events HTTP/1.1\r\nHost: localhost\r\nAccept: text/event-stream\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = Vec::new();
    client.read_to_end(&mut response).unwrap();
    let response = String::from_utf8(response).unwrap();
    assert!(
        response.contains("content-type: text/event-stream; charset=utf-8\r\n"),
        "{response:?}"
    );
    assert!(response.contains("data: first\n\n"), "{response:?}");
    assert!(response.contains(": keep-alive\n\n"), "{response:?}");
    assert!(response.contains("data: second\n\n"), "{response:?}");

    let mut quiet = TcpStream::connect(address).unwrap();
    quiet
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    quiet
        .write_all(b"GET /quiet HTTP/1.1\r\nHost: localhost\r\nAccept: text/event-stream\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut quiet_response = Vec::new();
    quiet.read_to_end(&mut quiet_response).unwrap();
    let quiet_response = String::from_utf8(quiet_response).unwrap();
    assert!(
        quiet_response.contains("data: quiet\n\n"),
        "{quiet_response:?}"
    );
    assert!(
        !quiet_response.contains(": keep-alive\n\n"),
        "omitting heartbeat_ms must disable heartbeats: {quiet_response:?}"
    );

    let output = wait_within_limit(server).unwrap();
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        normalize(&String::from_utf8_lossy(&output.stdout))
            .matches("Protocol\n")
            .count()
            == 2,
        "invalid intervals must be rejected before registering a producer: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn bundled_http_server_invokes_handler_on_accepted_stream() {
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = probe.local_addr().unwrap();
    drop(probe);
    let project = workspace("http_server_callback_project");
    let home = workspace("http_server_callback_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"http.server.callback.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ HTTPFormData, HTTPHeaders, HTTPMethod, HTTPNext, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer }} from std.http;\n\
             import {{ TCPListener }} from std.net::tcp;\n\
             import {{ stdout }} from std.io;\n\
             fn main(): Void {{\n\
             inmut captured_status: Int32 = 201;\n\
                 match HTTPServer.bind(\"tcp://127.0.0.1:{}\") {{\n\
                     Ok(listener) => {{\n\
                         mut router: HTTPRouter = HTTPRouter();\n\
                         _ = router.add_middleware((request: HTTPRequest, next: HTTPNext): HTTPResponse => {{ if request.path() == \"/captured/41\" {{ stdout.println(\"outer-before\"); }} mut response: HTTPResponse = next.proceed(request); if request.path() == \"/captured/41\" {{ mut ignored: HTTPResponse = next.proceed(request); stdout.println(\"outer-after\"); }} return response; }});\n\
                         _ = router.add_middleware((request: HTTPRequest, next: HTTPNext): HTTPResponse => {{ if request.path() == \"/captured/41\" {{ stdout.println(\"inner-before\"); }} mut response: HTTPResponse = next.proceed(request); if request.path() == \"/captured/41\" {{ stdout.println(\"inner-after\"); }} return response; }});\n\
                         match router.route(HTTPMethod.Get, \"/captured/:id\", \n\
                         (request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse => {{\n\
                             stdout.println(request.target());\n\
                             stdout.println(params.value(0));\n\
                             stdout.println(params.get(\"id\") ?? \"missing\");\n\
                             stdout.println(params.get(\"unknown\") ?? \"absent\");\n\
                             match request.header_values(\"x-tag\") {{ Ok(values) => {{ stdout.println(values.length); stdout.println(values[0]); stdout.println(values[1]); }} Error(_) => stdout.println(\"header lookup failed\"); }}\n\
             mut response_body: Array<Byte> = [0x63 as Byte, 0x61 as Byte, 0x70 as Byte];\n\
             mut response_headers = HTTPHeaders.create();\n\
             _ = response_headers.add(\"x-out\", \"first\");\n\
             _ = response_headers.add(\"X-Out\", \"second\");\n\
             if params.value(0) == \"41\" {{\n\
                 mut stream_headers = HTTPHeaders.create();\n\
                 _ = stream_headers.add(\"content-type\", \"text/event-stream; charset=utf-8\");\n\
                 _ = stream_headers.add(\"x-out\", \"first\");\n\
                 _ = stream_headers.add(\"X-Out\", \"second\");\n\
                 return match HTTPResponse.from_stream(captured_status, stream_headers, (index: UInt64): Array<Byte> => match index as Int32 {{
\
                     0 => if captured_status == 201 {{ [100 as Byte, 97 as Byte, 116 as Byte, 97 as Byte, 58 as Byte, 32 as Byte, 102 as Byte, 105 as Byte, 114 as Byte, 115 as Byte, 116 as Byte, 10 as Byte, 10 as Byte]; }} else {{ [0 as Byte]; }};
\
                     1 => [100 as Byte, 97 as Byte, 116 as Byte, 97 as Byte, 58 as Byte, 32 as Byte, 115 as Byte, 101 as Byte, 99 as Byte, 111 as Byte, 110 as Byte, 100 as Byte, 10 as Byte, 10 as Byte];
\
                     _ => {{ mut empty: Array<Byte> = Array(0); empty; }};
\
                 }}) {{\n\
                     Ok(response) => {{ stdout.println(response.status_code()); response; }}\n\
                     Error(_) => {{ mut failure_body: Array<Byte> = Array(0); HTTPResponse.from_bytes(500, failure_body); }}\n\
                 }};\n\
             }}\n\
             return match HTTPResponse.try_with_headers(captured_status, response_body, response_headers) {{\n\
                 Ok(response) => {{ stdout.println(response.status_code()); response; }}\n\
                 Error(_) => {{ mut failure_body: Array<Byte> = Array(0); HTTPResponse.from_bytes(500, failure_body); }}\n\
             }};\n\
                             }}) {{ Ok(_) => match router.route(HTTPMethod.Post, \"/captured/:id\", (request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse => match HTTPFormData.parse(request) {{ Ok(form) => {{ stdout.println(form.get(\"q\") ?? \"missing q\"); mut tags = form.get_all(\"tag\"); stdout.println(tags.length); stdout.println(tags[0]); stdout.println(tags[1]); HTTPResponse.from_bytes(202, [0x6f as Byte]); }} Error(error) => {{ stdout.println(error.to_string()); mut empty_form_body: Array<Byte> = Array(0); HTTPResponse.from_bytes(400, empty_form_body); }} }}) {{ Ok(_) => match router.serve_and_close(listener, 6) {{ Ok(count) => stdout.println(count); Error(error) => stdout.println(error.to_string()); }}; Error(error) => stdout.println(error.to_string()); }}; Error(error) => stdout.println(error.to_string()); }}\n\
                     }}\n\
                     Error(_) => stdout.println(\"listen failed\");\n\
                 }}\n\
             }}",
            address.port()
        ),
    )
    .unwrap();
    seed_exact_test_consent(&project, &home);
    let client_address = address;
    let client = std::thread::spawn(move || {
        let mut stream = None;
        for _ in 0..LOOPBACK_CONNECT_ATTEMPTS {
            if let Ok(connected) = std::net::TcpStream::connect(client_address) {
                stream = Some(connected);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let mut stream = stream.expect("Zirk HTTP server should accept loopback client");
        use std::io::{Read, Write};
        stream
            .write_all(b"GET /missing HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut missing_response = Vec::new();
        stream.read_to_end(&mut missing_response).unwrap();
        drop(stream);
        let mut wrong_method = std::net::TcpStream::connect(client_address).unwrap();
        wrong_method
            .write_all(b"PUT /captured/40 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut wrong_method_response = Vec::new();
        wrong_method
            .read_to_end(&mut wrong_method_response)
            .unwrap();
        drop(wrong_method);
        let mut first = std::net::TcpStream::connect(client_address).unwrap();
        first.write_all(b"GET /captured/41 HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Tag: first\r\nx-tag: second\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n").unwrap();
        let mut response = Vec::new();
        first.read_to_end(&mut response).unwrap();
        drop(first);
        let mut second = std::net::TcpStream::connect(client_address).unwrap();
        second.write_all(b"POST /captured/42 HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/x-www-form-urlencoded; charset=utf-8\r\nContent-Length: 25\r\nConnection: close\r\n\r\nq=hello+world&tag=a&tag=b").unwrap();
        let mut second_response = Vec::new();
        second.read_to_end(&mut second_response).unwrap();
        drop(second);
        let mut malformed = std::net::TcpStream::connect(client_address).unwrap();
        malformed.write_all(b"POST /captured/43 HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 5\r\nConnection: close\r\n\r\nq=%GG").unwrap();
        let mut malformed_response = Vec::new();
        malformed.read_to_end(&mut malformed_response).unwrap();
        drop(malformed);
        let many_fields = (0..257)
            .map(|index| format!("x={index}"))
            .collect::<Vec<_>>()
            .join("&");
        let mut excessive = std::net::TcpStream::connect(client_address).unwrap();
        write!(excessive, "POST /captured/44 HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", many_fields.len(), many_fields).unwrap();
        let mut excessive_response = Vec::new();
        excessive.read_to_end(&mut excessive_response).unwrap();
        let mut all_responses = missing_response;
        all_responses.extend_from_slice(&wrong_method_response);
        all_responses.extend_from_slice(&response);
        all_responses.extend_from_slice(&second_response);
        all_responses.extend_from_slice(&malformed_response);
        all_responses.extend_from_slice(&excessive_response);
        all_responses
    });
    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved HTTP server program");
    assert!(
        run.status.success(),
        "status: {}\nstdout: {}\nstderr: {}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let response = String::from_utf8(client.join().unwrap()).unwrap();
    assert_eq!(
        response.matches("HTTP/1.1 201 Created").count(),
        1,
        "{response}"
    );
    assert_eq!(
        response.matches("HTTP/1.1 404 Not Found").count(),
        1,
        "{response}"
    );
    assert_eq!(
        response.matches("HTTP/1.1 405 Method Not Allowed").count(),
        1,
        "{response}"
    );
    assert_eq!(
        response.matches("HTTP/1.1 400 Bad Request").count(),
        2,
        "{response}"
    );
    assert!(
        response.contains("allow: GET, POST\r\n"),
        "405 response must advertise its accepted method: {response}"
    );
    assert!(response.contains("data: first"), "{response}");
    assert!(response.contains("data: second"), "{response}");
    assert_eq!(
        response.matches("x-out: first\r\n").count(),
        1,
        "{response}"
    );
    assert_eq!(
        response.matches("x-out: second\r\n").count(),
        1,
        "{response}"
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "outer-before\ninner-before\n/captured/41\n41\n41\nabsent\n2\nfirst\nsecond\n201\ninner-after\nouter-after\nhello world\n2\na\nb\nProtocol\nTooManyFields\n6\n"
    );
    assert!(
        std::net::TcpStream::connect(address).is_err(),
        "serve_and_close must release the bound listener after six requests"
    );
}

#[test]
fn bundled_http_multipart_parser_preserves_binary_parts_and_untrusted_filename_metadata() {
    use std::io::Read;
    use std::thread;
    use std::time::Duration;

    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reservation.local_addr().unwrap();
    drop(reservation);
    let project = workspace("http_multipart_server_project");
    let home = workspace("http_multipart_server_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"http.multipart.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPError, HTTPMethod, HTTPMultipartData, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer, HTTPStreamChunk }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match HTTPServer.bind("tcp://127.0.0.1:{}") {{
        Ok(listener) => {{
            mut router: HTTPRouter = HTTPRouter();
            match router.route(HTTPMethod.Post, "/upload", (request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse => {{
                return match HTTPMultipartData.parse(request) {{
                    Error(error) => {{ stdout.println(error.to_string()); HTTPResponse.from_text(400, "invalid"); }}
                    Ok(data) => {{
                        stdout.println(data.part_count());
                        match data.part(0) {{
                            null => {{ stdout.println("missing first part"); HTTPResponse.from_text(500, "missing"); }}
                            first => {{
                                stdout.println(first.name());
                                stdout.println(first.filename() ?? "no filename");
                                stdout.println(first.content_type() ?? "no type");
                                mut first_bytes = first.bytes();
                                stdout.println(first_bytes.length);
                                stdout.println(first_bytes[0] as Int32);
                                match data.part(1) {{
                                    null => {{ stdout.println("missing second part"); HTTPResponse.from_text(500, "missing"); }}
                                    second => {{
                                        stdout.println(second.name());
                                        stdout.println(second.filename() ?? "no filename");
                                        stdout.println(second.has_temporary_upload());
                                        match second.read_temporary_upload(0, 1) {{
                                            HTTPStreamChunk.Bytes(chunk) => {{
                                                stdout.println(chunk.length);
                                                stdout.println(chunk[0] as Int32);
                                            }}
                                            HTTPStreamChunk.End => stdout.println("upload EOF");
                                            HTTPStreamChunk.Error(error) => stdout.println(error.to_string());
                                        }}
                                        match second.read_temporary_upload(1, 1) {{
                                            HTTPStreamChunk.Bytes(chunk) => stdout.println(chunk[0] as Int32);
                                            HTTPStreamChunk.End => stdout.println("upload EOF");
                                            HTTPStreamChunk.Error(error) => stdout.println(error.to_string());
                                        }}
                                        match second.read_temporary_upload(0, 65537) {{
                                            HTTPStreamChunk.Bytes(_) => stdout.println("upload limit missing");
                                            HTTPStreamChunk.End => stdout.println("upload limit missing");
                                            HTTPStreamChunk.Error(error) => match error {{ HTTPError.InvalidArgument => stdout.println("invalid upload range"); _ => stdout.println(error.to_string()); }}
                                        }}
                                        mut second_bytes = second.bytes();
                                        stdout.println(second_bytes.length);
                                        stdout.println(second_bytes[1] as Int32);
                                        stdout.println(second.close_temporary_upload());
                                        stdout.println(second.close_temporary_upload());
                                        HTTPResponse.from_text(200, "parsed");
                                    }}
                                }}
                            }}
                        }}
                    }}
                }}
            }}) {{
                Ok(_) => match router.serve(listener, 2) {{ Ok(_) => stdout.println("served"); Error(_) => stdout.println("serve failed"); }};
                Error(_) => stdout.println("route failed");
            }}
        }}
        Error(_) => stdout.println("listen failed");
    }}
}}"#,
            address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .envs(COLLECT_ALWAYS)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run multipart server");
    let client_address = address;
    let client = thread::spawn(move || {
        let requests: [&[u8]; 2] = [
            b"--zirk-boundary\r\nContent-Disposition: form-data; name=\"caption\"\r\n\r\nA\r\n--zirk-boundary\r\nContent-Disposition: form-data; name=\"upload\"; filename=\"../outside.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n\x00\xff\r\n--zirk-boundary--\r\n",
            b"--zirk-boundary\r\nContent-Disposition: form-data; name=x\r\n\r\npartial",
        ];
        let mut responses = Vec::new();
        for body in requests {
            let mut stream = None;
            for _ in 0..LOOPBACK_CONNECT_ATTEMPTS {
                if let Ok(connected) = std::net::TcpStream::connect(client_address) {
                    stream = Some(connected);
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
            let mut stream = stream.expect("multipart server should accept a connection");
            write!(stream, "POST /upload HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: multipart/form-data; boundary=\"zirk-boundary\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            stream.write_all(body).unwrap();
            let mut response = Vec::new();
            stream.read_to_end(&mut response).unwrap();
            responses.push(String::from_utf8(response).unwrap());
        }
        responses
    });
    let output = wait_within_limit(run).expect("wait for multipart server");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let responses = client.join().unwrap();
    assert!(responses[0].starts_with("HTTP/1.1 200"), "{}", responses[0]);
    assert!(responses[0].ends_with("parsed"), "{}", responses[0]);
    assert!(responses[1].starts_with("HTTP/1.1 400"), "{}", responses[1]);
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "2\ncaption\nno filename\nno type\n1\n65\nupload\n../outside.bin\ntrue\n1\n0\n255\ninvalid upload range\n2\n255\ntrue\ntrue\nProtocol\nserved\n"
    );
}

#[test]
fn bundled_http_server_routes_query_with_content_and_content_type() {
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = probe.local_addr().unwrap();
    drop(probe);
    let project = workspace("http_server_query_project");
    let home = workspace("http_server_query_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"http.server.query.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
        r#"import {{ HTTPHeaders, HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match HTTPServer.bind("tcp://127.0.0.1:{}") {{
        Ok(listener) => {{
            mut router: HTTPRouter = HTTPRouter();
            match router.route(HTTPMethod.Query, "/search", (request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse => {{
                stdout.println("query-handler");
                stdout.println(request.body().length);
                mut headers = HTTPHeaders.create();
                return match headers.add("accept-query", "\"application/query+json\"") {{
                    Ok(_) => {{
                        mut body: Array<Byte> = [113 as Byte, 117 as Byte, 101 as Byte, 114 as Byte, 121 as Byte, 45 as Byte, 111 as Byte, 107 as Byte];
                        match HTTPResponse.try_with_headers(200, body, headers) {{
                            Ok(response) => response;
                            Error(_) => HTTPResponse.from_text(500, "response failed");
                        }};
                    }}
                    Error(_) => HTTPResponse.from_text(500, "header failed");
                }};
            }}) {{
                Ok(_) => match router.serve(listener, 5) {{
                    Ok(count) => stdout.println(count);
                    Error(_) => stdout.println("serve failed");
                }};
                Error(_) => stdout.println("query route rejected");
            }}
        }}
        Error(_) => stdout.println("listen failed");
    }}
}}"#,
            address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let client_address = address;
    let client = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let mut stream = None;
        for _ in 0..LOOPBACK_CONNECT_ATTEMPTS {
            if let Ok(connected) = std::net::TcpStream::connect(client_address) {
                stream = Some(connected);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let mut stream = stream.expect("Zirk QUERY server should accept loopback client");
        stream
            .write_all(b"QUERY /search HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut empty_invalid_response = Vec::new();
        stream.read_to_end(&mut empty_invalid_response).unwrap();
        drop(stream);
        let mut stream = std::net::TcpStream::connect(client_address)
            .expect("Zirk QUERY server should reject missing media metadata");
        stream
            .write_all(b"QUERY /search HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 7\r\nConnection: close\r\n\r\n{\"q\":1}")
            .unwrap();
        let mut invalid_response = Vec::new();
        stream.read_to_end(&mut invalid_response).unwrap();
        drop(stream);
        let mut stream = std::net::TcpStream::connect(client_address)
            .expect("Zirk QUERY server should reject duplicate media metadata");
        stream
            .write_all(b"QUERY /search HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/query+json\r\nContent-Type: application/query+json\r\nContent-Length: 7\r\nConnection: close\r\n\r\n{\"q\":1}")
            .unwrap();
        let mut duplicate_invalid_response = Vec::new();
        stream.read_to_end(&mut duplicate_invalid_response).unwrap();
        drop(stream);
        let mut stream = std::net::TcpStream::connect(client_address)
            .expect("Zirk QUERY server should reject wildcard media metadata");
        stream
            .write_all(b"QUERY /search HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/*\r\nContent-Length: 7\r\nConnection: close\r\n\r\n{\"q\":1}")
            .unwrap();
        let mut wildcard_invalid_response = Vec::new();
        stream.read_to_end(&mut wildcard_invalid_response).unwrap();
        drop(stream);
        let mut stream = std::net::TcpStream::connect(client_address)
            .expect("Zirk QUERY server should accept the valid request");
        stream
            .write_all(b"QUERY /search HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/query+json\r\nContent-Length: 7\r\nConnection: close\r\n\r\n{\"q\":1}")
            .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        (
            empty_invalid_response,
            invalid_response,
            duplicate_invalid_response,
            wildcard_invalid_response,
            response,
        )
    });
    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved HTTP QUERY server program");
    assert!(
        run.status.success(),
        "status: {}\nstdout: {}\nstderr: {}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let (empty_invalid, invalid, duplicate_invalid, wildcard_invalid, response) =
        client.join().unwrap();
    let empty_invalid = String::from_utf8(empty_invalid).unwrap();
    assert!(
        empty_invalid.starts_with("HTTP/1.1 400 Bad Request\r\n"),
        "{empty_invalid}"
    );
    let invalid = String::from_utf8(invalid).unwrap();
    assert!(
        invalid.starts_with("HTTP/1.1 400 Bad Request\r\n"),
        "{invalid}"
    );
    let duplicate_invalid = String::from_utf8(duplicate_invalid).unwrap();
    assert!(
        duplicate_invalid.starts_with("HTTP/1.1 400 Bad Request\r\n"),
        "{duplicate_invalid}"
    );
    let wildcard_invalid = String::from_utf8(wildcard_invalid).unwrap();
    assert!(
        wildcard_invalid.starts_with("HTTP/1.1 400 Bad Request\r\n"),
        "{wildcard_invalid}"
    );
    let response = String::from_utf8(response).unwrap();
    assert!(
        response.starts_with("HTTP/1.1 200 OK\r\n"),
        "{response}; Zirk stdout: {}; stderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        response
            .to_ascii_lowercase()
            .contains("accept-query: \"application/query+json\"\r\n"),
        "server must preserve the configured Accept-Query field: {response}"
    );
    assert!(response.ends_with("query-ok"), "{response}");
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "query-handler\n7\n5\n"
    );
}

#[test]
fn bundled_http_router_rejects_duplicate_and_ambiguous_route_registrations() {
    let output = crate_of(
        "http_router_conflicts",
        &[(
            "main.zrk",
            "import { HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter } from std.http;\n\
             import { stdout } from std.io;\n\
             fn handler(request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse { return HTTPResponse.from_bytes(200, [0x6f as Byte]); }\n\
             fn main(): Void {\n\
                 mut router: HTTPRouter = HTTPRouter();\n\
                 match router.route(HTTPMethod.Get, \"/captured/:id\", handler) { Ok(_) => stdout.println(\"first registered\"); Error(_) => stdout.println(\"first rejected\"); }\n\
                 match router.route(HTTPMethod.Get, \"/captured/:id\", handler) { Ok(_) => stdout.println(\"duplicate accepted\"); Error(_) => stdout.println(\"duplicate rejected\"); }\n\
                 match router.route(HTTPMethod.Get, \"/:prefix/captured\", handler) { Ok(_) => stdout.println(\"ambiguous accepted\"); Error(_) => stdout.println(\"ambiguous rejected\"); }\n\
             }",
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "first registered\nduplicate rejected\nambiguous rejected\n"
    );
}

#[test]
fn bundled_http_router_installs_generated_route_tables_atomically() {
    let output = crate_of(
        "http_generated_route_table",
        &[(
            "main.zrk",
            "import { HTTPRequest, HTTPResponse, HTTPRouteHandler, HTTPRouteParameters, HTTPRouter } from std.http;\n\
             import { stdout } from std.io;\n\
             fn handler(_request: HTTPRequest, _params: HTTPRouteParameters): HTTPResponse { return HTTPResponse.from_text(200, \"generated\"); }\n\
             fn route(pattern: String): HTTPRouteHandler { return HTTPRouteHandler.create(\"GET\", pattern, -1, handler); }\n\
             fn main(): Void {\n\
                 mut router: HTTPRouter = HTTPRouter();\n\
                 mut invalid_batch: List<HTTPRouteHandler> = List();\n\
                 invalid_batch.add(route(\"/generated/:id\"));\n\
                 invalid_batch.add(route(\"/generated/:name\"));\n\
                 match router.register_route_table(invalid_batch) { Ok(_) => stdout.println(\"invalid batch accepted\"); Error(_) => stdout.println(\"invalid batch rejected\"); }\n\
                 mut valid_batch: List<HTTPRouteHandler> = List();\n\
                 valid_batch.add(route(\"/generated/:id\"));\n\
                 match router.register_route_table(valid_batch) { Ok(_) => stdout.println(\"valid batch registered\"); Error(_) => stdout.println(\"valid batch rejected\"); }\n\
             }",
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "invalid batch rejected\nvalid batch registered\n"
    );
}

#[test]
fn bundled_http_route_validation_runs_in_zirk_and_rejects_unsafe_patterns() {
    let source = r#"import { HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter } from std.http;
import { stdout } from std.io;
fn handler(request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse {
    return HTTPResponse.from_bytes(200, [0x6f as Byte]);
}
fn check(router: HTTPRouter, pattern: String): Void {
    match router.route(HTTPMethod.Get, pattern, handler) {
        Ok(_) => stdout.println("valid");
        Error(_) => stdout.println("invalid");
    }
}
fn main(): Void {
    mut router: HTTPRouter = HTTPRouter();
    check(router, "/");
    check(router, "/users/:user_id");
    check(router, "/users/%20");
    check(router, "users");
    check(router, "/users/");
    check(router, "/:id/:id");
    check(router, "/%2F");
    check(router, "/%2e%2e");
    check(router, "/:9id");
    check(router, "/bad?query");
    check(router, "/bad%GG");
    check(router, "/a//b");
    check(router, "/foo%00");
    check(router, "/foo%2fbar");
}"#;
    let output = crate_of("http_route_validation_source", &[("main.zrk", source)]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "valid\nvalid\nvalid\ninvalid\ninvalid\ninvalid\ninvalid\ninvalid\ninvalid\ninvalid\ninvalid\ninvalid\ninvalid\ninvalid\n"
    );
}

#[test]
fn standard_input_line_is_read_by_the_native_backend() {
    let output = crate_of_with_input(
        "standard_input_native",
        "import { stdin, stdout } from std.io;\nfn main(): Void { stdout.println(stdin.read_line()); }",
        "hola\n".as_bytes(),
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "hola\n");
}

#[test]
fn standard_error_is_written_to_the_process_error_stream() {
    let output = crate_of(
        "standard_error_native",
        &[(
            "main.zrk",
            "import { stderr } from std.io;\nfn main(): Void { stderr.print(\"warning\"); }",
        )],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(output.stdout, "");
    // CI enables the optional LLVM progress trace to diagnose native backend
    // failures. Keep the assertion focused on the program's stderr payload.
    let program_stderr = output
        .stderr
        .lines()
        .filter(|line| !line.starts_with("[zirk-codegen] "))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(program_stderr, "warning");
}

#[test]
fn an_external_package_reexport_compiles_and_runs_through_the_native_backend() {
    let dir = workspace("external_package_native");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("dep/src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"app\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.math: { from: \"path:dep\"; version: \"^1\"; } }\n",
    )
    .unwrap();
    write_entry(
        dir.join("src/main.zrk"),
        "import { stdout } from std.io;\nimport { math } from acme.math;\nfn main(): Void { stdout.println(math.answer()); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/.zkinit"),
        "project { name: \"acme.math\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/package.zrk"),
        "package acme.math;\nshare mod math from \"./math\";",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/math.zrk"),
        "share fn answer(): Int32 { return 42; }",
    )
    .unwrap();
    let manifest = zirk_cli::project::read_manifest(&dir.join("dep/.zkinit")).unwrap();
    let hash = zirk_cli::project::package_integrity_hash(&dir.join("dep"), &manifest).unwrap();
    std::fs::write(
        dir.join("zirk.lock"),
        zirk_cli::project::format_lockfile(&zirk_cli::project::Lockfile {
            packages: [(
                "acme.math".into(),
                zirk_cli::project::LockedPackage {
                    name: "acme.math".into(),
                    version: manifest.version.clone(),
                    source: "local".into(),
                    locator: "path:dep".into(),
                    revision: None,
                    registry_identity: None,
                    signing_key_id: None,
                    hash: format!("sha256:{hash}"),
                    package_root: manifest.entry.to_string_lossy().into_owned(),
                },
            )]
            .into(),
        }),
    )
    .unwrap();

    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&dir)
        .output()
        .expect("run external package");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(normalize(&String::from_utf8_lossy(&output.stdout)), "42\n");
}

#[test]
fn generic_union_aliases_cross_external_source_package_boundaries() {
    let dir = workspace("external_generic_union_alias_native");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("dep/src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"app\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.values: { from: \"path:dep\"; version: \"^1\"; } }\n",
    )
    .unwrap();
    write_entry(
        dir.join("src/main.zrk"),
        "import { stdout } from std.io;\nimport { api } from acme.values;\ntype Value = Int32 | String;\nfn show(value: Value): String { return match value { 42 => \"number\"; \"ready\" => \"text\"; _ => \"other\"; }; }\nfn main(): Void { stdout.println(show(api.echo(42))); stdout.println(show(api.echo(\"ready\"))); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/.zkinit"),
        "project { name: \"acme.values\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/package.zrk"),
        "package acme.values;\nshare mod api from \"./api\";",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/api.zrk"),
        "share type Choice<T> = T | String;\nshare fn echo(value: Choice<Int32>): Choice<Int32> { return value; }",
    )
    .unwrap();
    let manifest = zirk_cli::project::read_manifest(&dir.join("dep/.zkinit")).unwrap();
    let hash = zirk_cli::project::package_integrity_hash(&dir.join("dep"), &manifest).unwrap();
    std::fs::write(
        dir.join("zirk.lock"),
        zirk_cli::project::format_lockfile(&zirk_cli::project::Lockfile {
            packages: [(
                "acme.values".into(),
                zirk_cli::project::LockedPackage {
                    name: "acme.values".into(),
                    version: manifest.version.clone(),
                    source: "local".into(),
                    locator: "path:dep".into(),
                    revision: None,
                    registry_identity: None,
                    signing_key_id: None,
                    hash: format!("sha256:{hash}"),
                    package_root: manifest.entry.to_string_lossy().into_owned(),
                },
            )]
            .into(),
        }),
    )
    .unwrap();

    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&dir)
        .output()
        .expect("run generic union alias package client");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "number\ntext\n"
    );
}

#[test]
fn compiled_package_union_metadata_is_checked_before_link() {
    let dir = workspace("compiled_package_union_abi");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("dep/src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"app\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.values: { from: \"path:dep\"; version: \"^1\"; } }\n",
    )
    .unwrap();
    write_entry(
        dir.join("src/main.zrk"),
        "import { api } from acme.values;\nfn main(): Void { api.echo({ value: 42 }); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/.zkinit"),
        "project { name: \"acme.values\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/package.zrk"),
        "package acme.values;\nshare mod api from \"./api\";",
    )
    .unwrap();
    let api_path = dir.join("dep/src/api.zrk");
    std::fs::write(
        &api_path,
        "share type Choice = { value: Int32 } | String;\nshare fn echo(value: Choice): Choice { return value; }",
    )
    .unwrap();

    let package_build = TestCommand::new(compiler())
        .args(["build", "."])
        .current_dir(dir.join("dep"))
        .output()
        .expect("build the dependency package");
    assert_eq!(
        package_build.status.code(),
        Some(0),
        "package build stderr:\n{}",
        String::from_utf8_lossy(&package_build.stderr)
    );
    let metadata_path = dir.join("dep/build/union-package-metadata.zku");
    let metadata = zirk_ir::UnionPackageMetadata::decode(
        &std::fs::read(&metadata_path).expect("compiled package union metadata"),
    )
    .expect("versioned package ABI metadata");
    assert!(
        metadata
            .unions
            .iter()
            .any(|export| export.alias == "Choice"),
        "the compiled metadata must export the structural union alias: {metadata:?}"
    );

    let write_lock = || {
        let manifest = zirk_cli::project::read_manifest(&dir.join("dep/.zkinit")).unwrap();
        let hash = zirk_cli::project::package_integrity_hash(&dir.join("dep"), &manifest).unwrap();
        std::fs::write(
            dir.join("zirk.lock"),
            zirk_cli::project::format_lockfile(&zirk_cli::project::Lockfile {
                packages: [(
                    "acme.values".into(),
                    zirk_cli::project::LockedPackage {
                        name: "acme.values".into(),
                        version: manifest.version,
                        source: "local".into(),
                        locator: "path:dep".into(),
                        revision: None,
                        registry_identity: None,
                        signing_key_id: None,
                        hash: format!("sha256:{hash}"),
                        package_root: "src/package.zrk".into(),
                    },
                )]
                .into(),
            }),
        )
        .unwrap();
    };
    write_lock();

    let compatible = TestCommand::new(compiler())
        .args(["build", "."])
        .current_dir(&dir)
        .output()
        .expect("build the client against compatible package metadata");
    assert_eq!(
        compatible.status.code(),
        Some(0),
        "compatible package metadata stderr:\n{}",
        String::from_utf8_lossy(&compatible.stderr)
    );

    std::fs::write(
        &api_path,
        "share type Choice = { value: Int32; extra?: Int64 } | String;\nshare fn echo(value: Choice): Choice { return value; }",
    )
    .unwrap();
    write_lock();
    std::fs::remove_dir_all(dir.join("build")).unwrap();
    let stale = TestCommand::new(compiler())
        .args(["build", "."])
        .current_dir(&dir)
        .output()
        .expect("reject stale compiled package metadata");
    let stale_diagnostics = String::from_utf8_lossy(&stale.stderr);
    assert_ne!(stale.status.code(), Some(0), "stale metadata must fail");
    assert!(
        stale_diagnostics.contains("incompatible fingerprint")
            && stale_diagnostics.contains("rebuild the package"),
        "stale package diagnostics:\n{stale_diagnostics}"
    );
    assert!(
        !dir.join("build/main.o").exists(),
        "metadata compatibility must be checked before object emission"
    );

    let rebuilt_package = TestCommand::new(compiler())
        .args(["build", "."])
        .current_dir(dir.join("dep"))
        .output()
        .expect("rebuild the dependency after changing its union ABI");
    assert_eq!(rebuilt_package.status.code(), Some(0));
    let compatible_again = TestCommand::new(compiler())
        .args(["build", "."])
        .current_dir(&dir)
        .output()
        .expect("build the client against rebuilt package metadata");
    assert_eq!(
        compatible_again.status.code(),
        Some(0),
        "rebuilt package metadata stderr:\n{}",
        String::from_utf8_lossy(&compatible_again.stderr)
    );
}

#[test]
fn a_declaration_without_share_is_private_to_its_file() {
    let output = crate_of(
        "modules_private",
        &[
            (
                "main.zrk",
                "import { stdout } from std.io;\n\
                 import { helper } from \"./other\";\n\
                 fn main(): Void { stdout.println(helper()); }\n",
            ),
            ("other.zrk", "fn helper(): String { return \"x\"; }\n"),
        ],
    );

    assert_ne!(output.status, 0, "the private name should not resolve");
    assert!(
        output.stderr.contains("not accessible from this file"),
        "stderr:\n{}",
        output.stderr
    );
}

#[test]
fn two_files_may_import_from_each_other() {
    // Mutual imports are a normal program: nothing in this phase depends on the
    // order files are read. What matters is that each is read once.
    let output = crate_of(
        "modules_mutual",
        &[
            (
                "main.zrk",
                "import { stdout } from std.io;\n\
                 import { a } from \"./a\";\n\
                 stdout.println(a());\n",
            ),
            (
                "a.zrk",
                "import { b } from \"./b\";\n\
                 share fn a(): String { return b(); }\n",
            ),
            (
                "b.zrk",
                "import { a } from \"./a\";\n\
                 share fn b(): String { return \"desde b\"; }\n",
            ),
        ],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "desde b\n");
}

#[test]
fn a_missing_imported_file_is_reported_at_the_import() {
    let output = crate_of(
        "modules_missing",
        &[(
            "main.zrk",
            "import { thing } from \"./nowhere\";\nfn main(): Void { }\n",
        )],
    );

    assert_ne!(output.status, 0);
    assert!(
        output.stderr.contains("nowhere.zrk"),
        "the diagnostic must name the file it could not read:\n{}",
        output.stderr
    );
}

#[test]
fn two_shared_declarations_cannot_share_a_name() {
    // A crate has one namespace in this phase, so the collision is an error
    // and the diagnostic has to name the other file: a bare line number says
    // nothing when the two declarations live in different ones.
    let output = crate_of(
        "modules_collision",
        &[
            (
                "main.zrk",
                "import { helper } from \"./other\";\n\
                 share fn helper(): String { return \"a\"; }\n\
                 fn main(): Void { stdout.println(helper()); }\n",
            ),
            ("other.zrk", "share fn helper(): String { return \"b\"; }\n"),
        ],
    );

    assert_ne!(output.status, 0);
    assert!(
        output.stderr.contains("already defined") && output.stderr.contains("other.zrk"),
        "the diagnostic must name the other file:\n{}",
        output.stderr
    );
}

#[test]
fn an_import_alias_binds_only_the_alias() {
    // The declaration keeps its own name; the importing file only gets the one
    // it asked for. Otherwise the alias would add a name instead of renaming.
    let output = crate_of(
        "modules_alias",
        &[
            (
                "main.zrk",
                "import { stdout } from std.io;\n\
                 import { Role -> R, describe -> name } from \"./lib\";\n\
                 fn main(): Void { stdout.println(name(R.Guest)); }\n",
            ),
            (
                "lib.zrk",
                "share enum Role { Admin, Guest }\n\
                 share fn describe(r: Role): String {\n\
                 return match r { Role.Admin => \"admin\", Role.Guest => \"guest\" };\n\
                 }\n",
            ),
        ],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "guest\n");
}

#[test]
fn the_original_name_is_not_available_under_an_alias() {
    let output = crate_of(
        "modules_alias_hides",
        &[
            (
                "main.zrk",
                "import { stdout } from std.io;\n\
                 import { valor -> v } from \"./lib\";\n\
                 fn main(): Void { stdout.println(valor()); }\n",
            ),
            ("lib.zrk", "share fn valor(): Int32 { return 8; }\n"),
        ],
    );

    assert_ne!(output.status, 0, "the original name must not resolve");
    assert!(
        output.stderr.contains("not imported"),
        "stderr:\n{}",
        output.stderr
    );
}

#[test]
fn a_shared_declaration_still_has_to_be_imported() {
    // Being `share` publishes a declaration; it does not put it in scope
    // everywhere. Otherwise `import` would be decoration.
    let output = crate_of(
        "modules_needs_import",
        &[
            (
                "main.zrk",
                "import { stdout } from std.io;\n\
                 import { one } from \"./lib\";\n\
                 fn main(): Void { stdout.println(one() + two()); }\n",
            ),
            (
                "lib.zrk",
                "share fn one(): Int32 { return 1; }\n\
                 share fn two(): Int32 { return 2; }\n",
            ),
        ],
    );

    assert_ne!(output.status, 0);
    assert!(
        output.stderr.contains("not imported"),
        "stderr:\n{}",
        output.stderr
    );
}

#[test]
fn a_private_enum_is_not_reachable_from_another_file() {
    let output = crate_of(
        "modules_private_enum",
        &[
            (
                "main.zrk",
                "import { stdout } from std.io;\n\
                 import { E } from \"./lib\";\n\
                 fn main(): Void { stdout.println(match E.A { _ => \"x\" }); }\n",
            ),
            ("lib.zrk", "enum E { A }\n"),
        ],
    );

    assert_ne!(output.status, 0);
    assert!(
        output.stderr.contains("not accessible from this file"),
        "stderr:\n{}",
        output.stderr
    );
}

// --- Collector soundness (`fase-4e-colector-mark-sweep`, section 4) --------
//
// These are the load-bearing tests of that change: real `.zrk` programs,
// compiled and run as actual processes, against the real mark-sweep
// collector — not the runtime's own synthetic-object unit tests
// (`crates/zirk-runtime/src/collector.rs`), which prove the same properties
// at the mark/sweep level directly but never touch codegen's own shadow-stack
// instrumentation (design D2/D4/D5). `ZIRK_GC_THRESHOLD` (bytes, a minimum that
// `ZIRK_GC_STRESS` pins so it does not grow with the live set) forces
// collections to happen deterministically at a specific point, rather than
// hoping the default 1 MiB threshold happens to be crossed.

/// Like [`zirk`], but with extra environment variables set on the child
/// process and the source given inline rather than copied from the corpus —
/// these fixtures exist only to control `ZIRK_GC_THRESHOLD`, so they do not
/// belong alongside the generic corpus (whose runner has no per-file way to
/// set one).
fn zirk_with_env(source_text: &str, name: &str, env: &[(&str, &str)]) -> Output {
    let dir = workspace(name);
    let file = dir.join("main.zrk");
    write_entry(&file, source_text).expect("write the source fixture");

    let mut command = TestCommand::new(compiler());
    command
        .arg("run")
        .arg(file.file_name().expect("file name"))
        .current_dir(&dir);
    for (key, value) in env {
        command.env(key, value);
    }

    let output = command.output().expect("run the compiler");
    Output {
        status: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Design D4's own motivating hazard, reproduced end to end: `show(Marker(111),
/// Marker(222))` evaluates its two managed-reference arguments left to
/// right. With the collection threshold forced down to 1 byte, allocating
/// `Marker(222)` cannot help but cross it, triggering a real mark-sweep
/// collection while `Marker(111)`'s result lives *only* in whatever D4's
/// synthetic slot spilled it to (it has not reached a named local, and the
/// `show` call that would consume it has not happened yet). If that spill,
/// or the zero-init that keeps the shadow stack from reading garbage in the
/// slot before it (D5), were missing or wrong, this either prints the wrong
/// id, prints garbage, or the process crashes outright — not a subtle
/// off-by-one, a use-after-free.
#[test]
fn d4_hazard_the_first_constructor_argument_survives_a_collection_triggered_by_the_second() {
    let source = "import { stdout } from std.io;\nclass Marker {\n\
        id: Int32;\n\
        construct(id: Int32) { this.id = id; }\n\
    }\n\n\
    fn show(a: Marker, b: Marker): Void {\n\
        stdout.println(a.id);\n\
        stdout.println(b.id);\n\
    }\n\n\
    fn main(): Void {\n\
        show(Marker(111), Marker(222));\n\
    }";

    let output = zirk_with_env(
        source,
        "gc_d4_hazard",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "111\n222\n",
        "the first argument's object must survive intact, not be collected \n\
         out from under the second argument's own construction"
    );
}

/// A sanity control for the test above: the same program, with the default
/// (generous) threshold, so a regression that happens to depend on the
/// *particular* low threshold used above (rather than on D4 itself) would
/// still be caught by comparison.
#[test]
fn d4_hazard_fixture_is_correct_without_a_forced_collection_too() {
    let source = "import { stdout } from std.io;\nclass Marker {\n\
        id: Int32;\n\
        construct(id: Int32) { this.id = id; }\n\
    }\n\n\
    fn show(a: Marker, b: Marker): Void {\n\
        stdout.println(a.id);\n\
        stdout.println(b.id);\n\
    }\n\n\
    fn main(): Void {\n\
        show(Marker(111), Marker(222));\n\
    }";

    let output = zirk_with_env(source, "gc_d4_hazard_control", &[]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "111\n222\n");
}

#[test]
fn captured_structural_union_payload_survives_forced_gc() {
    let source = "import { stdout } from std.io;\n\
        type Payload = { text: String };\n\
        type Value = Payload | 42;\n\
        class Churn { value: Int32; construct(value: Int32) { this.value = value; } }\n\
        fn main(): Void {\n\
            inmut captured: Value = { text: \"structural payload survives\" };\n\
            inmut read: Fn() => Value = (): Value => captured;\n\
            mut i = 0;\
            while i < 12000 { mut discarded = Churn(i); i = i + 1; }\n\
            mut value: Value = read();\n\
            stdout.println(match value { 42 => \"number\"; _ => value.text; });\n\
        }";

    let output = zirk_with_env(
        source,
        "gc_captured_structural_union",
        &[
            ("ZIRK_GC_THRESHOLD", "1"),
            ("ZIRK_GC_STRESS", "1"),
            ("ZIRK_GC_TRACE", "1"),
        ],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "structural payload survives\n");
    assert!(output.stderr.contains("[zirk-gc] collection"));
}

#[test]
fn union_narrowing_payload_survives_error_cleanup_and_forced_gc() {
    let source = "import { stdout } from std.io;\n\
        type Payload = { kind: \"text\"; text: String };\n\
        type Value = Payload | Int32;\n\
        class Churn { value: Int32; construct(value: Int32) { this.value = value; } }\n\
        fn describe(value: Value): String {\n\
            if value is Payload { return match value.kind { \"text\" => value.text; }; }\n\
            return \"number\";\n\
        }\n\
        fn fail(value: Value): String throws InvalidArgumentError {\n\
            if value is Payload { throw InvalidArgumentError(value.text); }\n\
            return \"number\";\n\
        }\n\
        fn main(): Void {\n\
            inmut value: Value = { kind: \"text\", text: \"payload stays live through cleanup\" };\n\
            stdout.println(describe(value));\n\
            try { _ = fail(value); }\n\
            catch InvalidArgumentError(error) { stdout.println(error.message()); }\n\
            finally {\n\
                mut i = 0;\n\
                while i < 12000 { mut discarded = Churn(i); i = i + 1; }\n\
                stdout.println(describe(value));\n\
                stdout.println(\"cleanup\");\n\
            }\n\
        }";

    let output = zirk_with_env(
        source,
        "gc_union_narrowing_error_cleanup",
        &[
            ("ZIRK_GC_THRESHOLD", "1"),
            ("ZIRK_GC_STRESS", "1"),
            ("ZIRK_GC_TRACE", "1"),
        ],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "payload stays live through cleanup\npayload stays live through cleanup\npayload stays live through cleanup\ncleanup\n"
    );
    assert!(output.stderr.contains("[zirk-gc] collection"));
}

#[test]
fn throwable_can_explicitly_retain_a_secondary_cleanup_failure() {
    let source = r#"import { stdout } from std.io;
class Failure implements Throwable {
    inmut detail: String;
    construct(detail: String) { this.detail = detail; }
    message(): String { return this.detail; }
    code(): String { return "FAILURE"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}
fn main(): Void {
    inmut primary: Failure = Failure("startup failed");
    inmut cleanup: Failure = Failure("resource close failed");
    primary.add_suppressed(cleanup);
    if primary.suppressed() != null { stdout.println("secondary failure retained"); }
    else { stdout.println("missing cleanup failure"); }
}"#;
    let output = zirk_with_env(source, "throwable_explicit_suppressed", &[]);
    assert_eq!(output.status, 0, "stderr: {}", output.stderr);
    assert_eq!(normalize(&output.stdout), "secondary failure retained\n");
}

#[test]
fn managed_union_elements_survive_forced_gc_in_ordered_sequences() {
    let source = r#"import { stdout } from std.io;
class Payload {
    text: String;
    construct(text: String) { this.text = text; }
}
type Item = Payload | Int32;
fn main(): Void {
    mut deque: Deque<Item> = Deque();
    mut queue: Queue<Item> = Queue();
    mut stack: Stack<Item> = Stack();
    mut list: List<Item> = List();
    mut array: Array<Item> = Array(96);
    mut index: Int32 = 0;
    while index < 96 {
        deque.push_back(Payload("deque-" + index.to_string()));
        queue.enqueue(Payload("queue-" + index.to_string()));
        stack.push(Payload("stack-" + index.to_string()));
        list.add(Payload("list-" + index.to_string()));
        array[index] = Payload("array-" + index.to_string());
        mut churn: Payload = Payload("temporary-" + index.to_string());
        index = index + 1;
    }
    mut array_clone: Array<Item> = array.clone();
    mut deque_count: Int32 = 0;
    for item in deque {
        if item is Payload {
            if item.text.length > 0 { deque_count = deque_count + 1; }
            mut churn: Payload = Payload(item.text);
        }
    }
    mut list_count: Int32 = 0;
    for item in list {
        if item is Payload {
            if item.text.length > 0 { list_count = list_count + 1; }
            mut churn: Payload = Payload(item.text);
        }
    }
    mut array_count: Int32 = 0;
    index = 0;
    while index < 96 {
        inmut item: Item = array[index];
        if item is Payload {
            if item.text.length > 0 { array_count = array_count + 1; }
            mut churn: Payload = Payload(item.text);
        }
        index = index + 1;
    }
    mut clone_count: Int32 = 0;
    index = 0;
    while index < 96 {
        inmut item: Item = array_clone[index];
        if item is Payload {
            if item.text.length > 0 { clone_count = clone_count + 1; }
            mut churn: Payload = Payload(item.text);
        }
        index = index + 1;
    }
    mut queue_count: Int32 = 0;
    mut queue_done: Boolean = false;
    while !queue_done {
        match queue.dequeue() {
            Result.Ok(item) => {
                if item is Payload {
                    if item.text.length > 0 { queue_count = queue_count + 1; }
                    mut churn: Payload = Payload(item.text);
                }
            }
            Result.Error(_) => { queue_done = true; }
        }
    }
    mut stack_count: Int32 = 0;
    mut stack_done: Boolean = false;
    while !stack_done {
        match stack.pop() {
            Result.Ok(item) => {
                if item is Payload {
                    if item.text.length > 0 { stack_count = stack_count + 1; }
                    mut churn: Payload = Payload(item.text);
                }
            }
            Result.Error(_) => { stack_done = true; }
        }
    }
    stdout.println(deque_count.to_string());
    stdout.println(list_count.to_string());
    stdout.println(array_count.to_string());
    stdout.println(clone_count.to_string());
    stdout.println(queue_count.to_string());
    stdout.println(stack_count.to_string());
}
main();"#;

    let output = zirk_with_env(
        source,
        "managed_union_sequence_gc",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "96\n96\n96\n96\n96\n96\n");
}

#[test]
fn removing_union_payloads_from_ordered_sequences_releases_gc_edges() {
    let source = r#"import { stdout } from std.io;
class Payload {
    text: String;
    construct(text: String) { this.text = text; }
}
type Item = Payload | Int32;
fn release_deque(): Weak<Payload> {
    mut values: Deque<Item> = Deque();
    mut payload: Payload = Payload("deque");
    mut weak: Weak<Payload> = Weak.from(payload);
    values.push_back(payload);
    mut index: Int32 = 0;
    while index < 96 {
        values.push_back(Payload("deque-filler"));
        index = index + 1;
    }
    _ = values.pop_front();
    return weak;
}
fn release_queue(): Weak<Payload> {
    mut values: Queue<Item> = Queue();
    mut payload: Payload = Payload("queue");
    mut weak: Weak<Payload> = Weak.from(payload);
    values.enqueue(payload);
    mut index: Int32 = 0;
    while index < 96 {
        values.enqueue(Payload("queue-filler"));
        index = index + 1;
    }
    _ = values.dequeue();
    return weak;
}
fn release_stack(): Weak<Payload> {
    mut values: Stack<Item> = Stack();
    mut index: Int32 = 0;
    while index < 96 {
        values.push(Payload("stack-filler"));
        index = index + 1;
    }
    mut payload: Payload = Payload("stack");
    mut weak: Weak<Payload> = Weak.from(payload);
    values.push(payload);
    _ = values.pop();
    return weak;
}
fn main(): Void {
    mut deque_weak: Weak<Payload> = release_deque();
    mut queue_weak: Weak<Payload> = release_queue();
    mut stack_weak: Weak<Payload> = release_stack();
    mut index: Int32 = 0;
    while index < 32 {
        mut churn: Payload = Payload("temporary");
        index = index + 1;
    }
    stdout.println(deque_weak.is_alive.to_string());
    stdout.println(queue_weak.is_alive.to_string());
    stdout.println(stack_weak.is_alive.to_string());
}
main();"#;

    let output = zirk_with_env(
        source,
        "union_sequence_edges_released",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "false\nfalse\nfalse\n");
}

#[test]
fn growing_deque_keeps_managed_payloads_alive_during_forced_gc() {
    let source = r#"import { stdout } from std.io;
class Payload {
    value: Int32;
    construct(value: Int32) { this.value = value; }
}
fn main(): Void {
    mut deque: Deque<Payload> = Deque();
    mut index: Int32 = 0;
    while index < 96 {
        deque.push_back(Payload(index));
        index = index + 1;
    }
    index = 0;
    while index < 96 {
        mut churn: Payload = Payload(index + 1000);
        index = index + 1;
    }
    mut deque_count: Int32 = 0;
    for item in deque {
        mut iter_churn: Payload = Payload(item.value + 1000);
        deque_count = deque_count + 1;
    }
    stdout.println(deque_count.to_string());
}
main();"#;

    let output = zirk_with_env(
        source,
        "deque_growth_gc",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "96\n");
}

#[test]
fn growing_queue_keeps_managed_payloads_alive_during_forced_gc() {
    let source = r#"import { stdout } from std.io;
class Payload {
    value: Int32;
    construct(value: Int32) { this.value = value; }
}
fn main(): Void {
    mut queue: Queue<Payload> = Queue();
    mut index: Int32 = 0;
    while index < 96 {
        queue.enqueue(Payload(index));
        index = index + 1;
    }
    index = 0;
    while index < 96 {
        mut churn: Payload = Payload(index + 1000);
        index = index + 1;
    }
    match queue.dequeue() {
        Result.Ok(item) => stdout.println(item.value.to_string());
        Result.Error(_) => stdout.println("queue-empty");
    }
}
main();"#;

    let output = zirk_with_env(
        source,
        "queue_growth_gc",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "0\n");
}

#[test]
fn growing_stack_keeps_managed_payloads_alive_during_forced_gc() {
    let source = r#"import { stdout } from std.io;
class Payload {
    value: Int32;
    construct(value: Int32) { this.value = value; }
}
fn main(): Void {
    mut stack: Stack<Payload> = Stack();
    mut index: Int32 = 0;
    while index < 96 {
        stack.push(Payload(index));
        index = index + 1;
    }
    index = 0;
    while index < 96 {
        mut churn: Payload = Payload(index + 1000);
        index = index + 1;
    }
    match stack.pop() {
        Result.Ok(item) => stdout.println(item.value.to_string());
        Result.Error(_) => stdout.println("stack-empty");
    }
}
main();"#;

    let output = zirk_with_env(
        source,
        "stack_growth_gc",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "95\n");
}

#[test]
fn map_iteration_keeps_managed_values_alive_during_forced_gc() {
    let source = r#"import { stdout } from std.io;
class Payload {
    value: Int32;
    construct(value: Int32) { this.value = value; }
}
fn main(): Void {
    mut values: Map<Int32, Payload> = Map();
    mut index: Int32 = 0;
    while index < 96 {
        values.set(index, Payload(index));
        index = index + 1;
    }
    mut sum: Int32 = 0;
    for entry in values.entries() {
        mut churn: Payload = Payload(entry[1].value + 1000);
        sum = sum + entry[1].value;
    }
    stdout.println(sum.to_string());
}
main();"#;

    let output = zirk_with_env(
        source,
        "map_iteration_gc",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "4560\n");
}

#[test]
fn map_iteration_error_cleanup_preserves_entries_under_forced_gc() {
    let source = r#"import { stdout } from std.io;
class Payload {
    value: Int32;
    construct(value: Int32) { this.value = value; }
}
fn fail_during_iteration(values: Map<Int32, Payload>): Void throws InvalidArgumentError {
    for entry in values.entries() {
        throw InvalidArgumentError(entry[1].value.to_string());
    }
}
fn main(): Void {
    mut values: Map<Int32, Payload> = Map();
    mut index: Int32 = 0;
    while index < 96 {
        values.set(index, Payload(index));
        index = index + 1;
    }
    try {
        fail_during_iteration(values);
    }
    catch InvalidArgumentError(error) {
        stdout.println(error.message());
    }
    index = 0;
    while index < 12000 {
        mut discarded: Payload = Payload(index + 1000);
        index = index + 1;
    }
    mut sum: Int32 = 0;
    for entry in values.entries() {
        sum = sum + entry[1].value;
    }
    stdout.println(sum.to_string());
}
main();"#;

    let output = zirk_with_env(
        source,
        "map_iteration_error_cleanup_gc",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "0\n4560\n");
}

#[test]
fn set_iteration_keeps_managed_elements_alive_during_forced_gc() {
    let source = r#"import { stdout } from std.io;
class Payload {
    value: Int32;
    construct(value: Int32) { this.value = value; }
}
fn main(): Void {
    mut values: Set<Payload> = Set();
    mut index: Int32 = 0;
    while index < 96 {
        values.add(Payload(index));
        index = index + 1;
    }
    mut sum: Int32 = 0;
    for value in values {
        mut churn: Payload = Payload(value.value + 1000);
        sum = sum + value.value;
    }
    stdout.println(sum.to_string());
}
main();"#;

    let output = zirk_with_env(
        source,
        "set_iteration_gc",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "4560\n");
}

#[test]
fn array_and_list_retain_managed_values_during_forced_gc() {
    let source = r#"import { stdout } from std.io;
class Payload {
    value: Int32;
    construct(value: Int32) { this.value = value; }
}
class Churn {
    value: Int32;
    construct(value: Int32) { this.value = value; }
}
fn fill(array: Array<Payload>, list: List<Payload>): Void {
    mut index: Int32 = 0;
    while index < 64 {
        mut payload: Payload = Payload(index);
        array[index] = payload;
        list.add(payload);
        index = index + 1;
    }
}
fn main(): Void {
    mut array: Array<Payload> = Array(64);
    mut list: List<Payload> = List();
    fill(array, list);
    mut churn_index: Int32 = 0;
    while churn_index < 128 {
        mut discarded: Churn = Churn(churn_index);
        churn_index = churn_index + 1;
    }
    mut array_sum: Int32 = 0;
    mut index: Int32 = 0;
    while index < 64 {
        array_sum = array_sum + array[index].value;
        index = index + 1;
    }
    mut list_sum: Int32 = 0;
    for payload in list { list_sum = list_sum + payload.value; }
    stdout.println(array_sum.to_string());
    stdout.println(list_sum.to_string());
}
main();"#;

    let output = zirk_with_env(
        source,
        "array_list_managed_values_forced_gc",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "2016\n2016\n");
}

#[test]
fn map_stored_union_payload_survives_forced_gc() {
    let source = "import { stdout } from std.io;\n\
        class Payload { text: String; value: Int32; construct(text: String, value: Int32) { this.text = text; this.value = value; } }\n\
        type Value = Payload | 42;\n\
        type TextKey = String | Int32;\n\
        type ManagedValue = Payload | Int32;\n\
        type NestedValue = { value: Value };\n\
        enum WrappedValue { Nested(value: NestedValue), Empty }\n\
        class Churn { value: Int32; construct(value: Int32) { this.value = value; } }\n\
        fn store(values: Map<Int32, Value>, nested: Map<Int32, NestedValue>, wrapped: Map<Int32, WrappedValue>, union_keys: Map<TextKey, Int32>, union_elements: Set<TextKey>, managed_elements: Set<ManagedValue>): Void {\n\
            inmut payload: Payload = Payload(\"map union survives\", 1);\n\
            mut index: Int32 = 1;\n\
            while index <= 128 { values.set(index, payload); index = index + 1; }\n\
            inmut replacement: Payload = Payload(\"map union replaced\", 2);\n\
            values.set(1, replacement);\n\
            inmut union_value: Value = payload;\n\
            inmut nested_value: NestedValue = { value: union_value };\n\
            nested.set(1, nested_value);\n\
            wrapped.set(1, WrappedValue.Nested(nested_value));\n\
            mut source_key: String = \"snapshot survives\";\n\
            inmut text_key: TextKey = source_key;\n\
            union_keys.set(text_key, 93);\n\
            union_elements.add(text_key);\n\
            union_elements.add(7);\n\
            inmut managed_value: ManagedValue = payload;\n\
            managed_elements.add(managed_value);\n\
            mut set_index: Int32 = 0;\n\
            while set_index < 32 {\n\
                mut set_payload: Payload = Payload(\"managed set value\", set_index);\n\
                inmut set_value: ManagedValue = set_payload;\n\
                managed_elements.add(set_value);\n\
                set_index = set_index + 1;\n\
            }\n\
            source_key[0] = 'x';\n\
        }\n\
        fn main(): Void {\n\
            mut values: Map<Int32, Value> = Map();\n\
            mut nested: Map<Int32, NestedValue> = Map();\n\
            mut wrapped: Map<Int32, WrappedValue> = Map();\n\
            mut union_keys: Map<TextKey, Int32> = Map();\n\
            mut union_elements: Set<TextKey> = Set();\n\
            mut managed_elements: Set<ManagedValue> = Set();\n\
            store(values, nested, wrapped, union_keys, union_elements, managed_elements);\n\
            mut i = 0;\n\
            while i < 12000 { mut discarded = Churn(i); i = i + 1; }\n\
            inmut fallback: Value = 42;\n\
            mut value: Value = values.get(1) ?? fallback;\n\
            stdout.println(match value { 42 => \"number\"; _ => value.text; });\n\
            mut grown_value: Value = values.get(128) ?? fallback;\n\
            stdout.println(match grown_value { 42 => \"number\"; _ => grown_value.text; });\n\
            inmut fallback_nested: NestedValue = { value: fallback };\n\
            inmut nested_value: NestedValue = nested.get(1) ?? fallback_nested;\n\
            mut nested_union: Value = nested_value.value;\n\
            stdout.println(match nested_union { 42 => \"number\"; _ => nested_union.text; });\n\
            inmut wrapped_value: WrappedValue = wrapped.get(1) ?? WrappedValue.Empty;\n\
            stdout.println(match wrapped_value { WrappedValue.Nested(_) => \"enum nested union survives\"; WrappedValue.Empty => \"empty\"; });\n\
            stdout.println((union_keys.get(\"snapshot survives\") ?? 0).to_string());\n\
            stdout.println(union_elements.contains(\"snapshot survives\").to_string());\n\
            stdout.println(union_elements.contains(7).to_string());\n\
            mut managed_sum: Int32 = 0;\n\
            mut managed_count: Int32 = 0;\n\
            mut original_survives: Boolean = false;\n\
            for managed_value in managed_elements {\n\
                if managed_value is Payload {\n\
                    managed_sum = managed_sum + managed_value.value;\n\
                    if managed_value.text == \"managed set value\" { managed_count = managed_count + 1; }\n\
                    if managed_value.text == \"map union survives\" { original_survives = true; }\n\
                }\n\
            }\n\
            stdout.println(managed_sum.to_string());\n\
            stdout.println(managed_count.to_string());\n\
            stdout.println(original_survives.to_string());\n\
        }";

    let output = zirk_with_env(
        source,
        "gc_map_stored_union_payload",
        &[
            ("ZIRK_GC_THRESHOLD", "1"),
            ("ZIRK_GC_STRESS", "1"),
            ("ZIRK_GC_TRACE", "1"),
        ],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "map union replaced\nmap union survives\nmap union survives\nenum nested union survives\n93\ntrue\ntrue\n497\n32\ntrue\n"
    );
    assert!(output.stderr.contains("[zirk-gc] collection"));
}

#[test]
fn nested_union_enum_tuple_collection_keys_survive_forced_gc() {
    let source = r#"import { stdout } from std.io;
enum Payload { Text(text: String), Number(value: Int32) }
type Item = Payload | Int32;
type Composite = Tuple<Item, Int32>;
enum Envelope { Item(value: Item), Empty }
class Churn { value: Int32; construct(value: Int32) { this.value = value; } }
fn fill(values: Map<Composite, Envelope>, keys: Set<Composite>): Void {
    inmut payload: Item = Payload.Text("nested union key survives");
    inmut key: Composite = (payload, 7);
    values.set(key, Envelope.Item(payload));
    keys.add(key);
}
fn main(): Void {
    mut values: Map<Composite, Envelope> = Map();
    mut keys: Set<Composite> = Set();
    fill(values, keys);
    mut i: Int32 = 0;
    while i < 12000 { mut discarded = Churn(i); i = i + 1; }
    inmut payload: Item = Payload.Text("nested union key survives");
    inmut key: Composite = (payload, 7);
    inmut fallback: Envelope = Envelope.Empty;
    mut stored: Envelope = values.get(key) ?? fallback;
    stdout.println(match stored {
        Envelope.Item(item) => match item {
            Payload.Text(text) => text;
            _ => "wrong payload";
        };
        Envelope.Empty => "missing";
    });
    stdout.println(keys.contains(key).to_string());
}
main();"#;

    let output = zirk_with_env(
        source,
        "gc_nested_union_enum_tuple_collection_keys",
        &[
            ("ZIRK_GC_THRESHOLD", "1"),
            ("ZIRK_GC_STRESS", "1"),
            ("ZIRK_GC_TRACE", "1"),
        ],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "nested union key survives\ntrue\n"
    );
    assert!(output.stderr.contains("[zirk-gc] collection"));
}

#[test]
fn enum_text_collection_snapshots_survive_forced_gc() {
    let source = r#"import { stdout } from std.io;
enum TextKey { Name(value: String), Character(value: Char), Empty }
class Churn { value: Int32; construct(value: Int32) { this.value = value; } }
fn main(): Void {
    mut values: Map<TextKey, Int32> = Map();
    mut keys: Set<TextKey> = Set();
    mut index: Int32 = 0;
    while index < 64 {
        mut source: String = "snapshot " + index.to_string();
        inmut key: TextKey = TextKey.Name(source);
        values.set(key, index);
        keys.add(key);
        source[0] = "x";
        index = index + 1;
    }
    inmut character: TextKey = TextKey.Character('é');
    values.set(character, 100);
    keys.add(character);
    mut discarded: Int32 = 0;
    while discarded < 12000 {
        mut value: Churn = Churn(discarded);
        discarded = discarded + 1;
    }
    mut total: Int32 = 0;
    mut found: Int32 = 0;
    mut probe: Int32 = 0;
    while probe < 64 {
        inmut key: TextKey = TextKey.Name("snapshot " + probe.to_string());
        if keys.contains(key) { found = found + 1; }
        total = total + (values.get(key) ?? -1000);
        probe = probe + 1;
    }
    if keys.contains(TextKey.Character('é')) { found = found + 1; }
    total = total + (values.get(TextKey.Character('é')) ?? -1000);
    stdout.println(keys.length.to_string());
    stdout.println(found.to_string());
    stdout.println(total.to_string());
}"#;
    let output = zirk_with_env(
        source,
        "gc_enum_text_collection_keys",
        &[
            ("ZIRK_GC_THRESHOLD", "1"),
            ("ZIRK_GC_STRESS", "1"),
            ("ZIRK_GC_TRACE", "1"),
        ],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "65\n65\n2116\n");
    assert!(output.stderr.contains("[zirk-gc] collection"));
}

/// `docs/decisions/ADR-003-investigacion-fase-4.md`'s probe 1 cycle (two
/// `Node`s referencing each other through a nullable field), discarded
/// immediately, repeated under sustained allocation pressure with a small
/// forced threshold — mirroring probe 5's own loop shape, scaled down to a
/// bound this suite can run quickly.
///
/// What this proves directly: the collector runs repeatedly against a
/// program that is *entirely* built from unreachable cycles (nothing else
/// this program allocates is ever kept) without crashing, hanging, or
/// corrupting the run — real evidence, not merely that the process exits
/// zero, since a cycle is exactly the shape a naive "collect only what has
/// zero incoming references" scheme would leak forever. What it does *not*
/// prove by itself — this suite has no portable way to observe another
/// process' RSS — is the exact byte count reclaimed; that half is covered
/// directly, at the byte level, by `crates/zirk-runtime/src/collector.rs`'s
/// own `an_unreachable_cycle_is_fully_reclaimed` unit test, which asserts
/// live-byte accounting drops to exactly zero for this identical shape.
#[test]
fn a_sustained_loop_of_discarded_reference_cycles_completes_under_a_small_threshold() {
    let source = "import { stdout } from std.io;\nclass Node {\n\
        mut next: Node?;\n\
        construct() { }\n\
    }\n\n\
    fn churn(n: Int32): Void {\n\
        mut i = 0;\n\
        while i < n {\n\
            mut a = Node();\n\
            mut b = Node();\n\
            a.next = b;\n\
            b.next = a;\n\
            i = i + 1;\n\
        }\n\
    }\n\n\
    fn main(): Void {\n\
        churn(300000);\n\
        stdout.println(\"done\");\n\
    }";

    let output = zirk_with_env(source, "gc_cycle_churn", &[("ZIRK_GC_THRESHOLD", "8192")]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "done\n");
}

/// `String` values built and discarded in a tight loop, with the GC threshold
/// forced down to a small value, must complete without leaking or corrupting
/// — evidence that the new string descriptor makes string allocations ordinary
/// GC objects.
#[test]
fn a_sustained_loop_of_discarded_strings_completes_under_a_small_threshold() {
    let source = "import { stdout } from std.io;\nfn churn(n: Int32): Void {\n\
        mut i = 0;\n\
        while i < n {\n\
            mut s = \"x\" + i.to_string();\n\
            i = i + 1;\n\
        }\n\
    }\n\
    \n\
    fn main(): Void {\n\
        churn(50000);\n\
        stdout.println(\"done\");\n\
    }";

    let output = zirk_with_env(source, "gc_string_churn", &[("ZIRK_GC_THRESHOLD", "8192")]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "done\n");
}

/// A regression test for a real bug found while implementing
/// `parallel-cpu-regions`: `crates/zirk-codegen-llvm/src/emit.rs`'s
/// `gc_reference_paths` was missing match arms for `Array<T>`/`List<T>`/
/// `Range`/`Map<K,V>`/`Set<T>` — those types are correctly flagged by
/// `IrType::is_managed_reference` (so a slot of one of them gets zero-
/// initialized at function entry), but the table that turns a gc-root slot
/// into an actual root *address* silently produced zero entries for them, so
/// such a local variable was invisible to every collection. `List<T>`
/// exposed it easily: each `.add()` can trigger its own buffer-growth
/// allocation, and if a collection lands during one of those while nothing
/// else roots the list, the collector can reclaim the list itself (or the
/// buffer it referenced) while it is still very much in use — silently
/// wrong results (elements read back as zero) or a crash, depending on
/// exact memory reuse. `Array<T>` (built in one allocation, no further
/// allocation while filling it) happened not to expose it in ordinary use.
/// This grows a `List<Int32>` one element at a time under a small forced
/// threshold — this exact shape crashed or printed the wrong sum before the
/// fix (verified by re-reverting the fix locally and re-running this test).
#[test]
fn a_list_survives_repeated_buffer_growth_under_a_small_threshold() {
    let source = "import { stdout } from std.io;\nfn main(): Void {\n\
        mut values: List<Int32> = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];\n\
        mut total: Int32 = 0;\n\
        for v in values {\n\
            total = total + v * v;\n\
        }\n\
        stdout.println(total);\n\
    }";

    let output = zirk_with_env(source, "gc_list_growth", &[("ZIRK_GC_THRESHOLD", "200")]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "385\n");
}

/// An object reachable only from a still-active *outer* frame (`main`'s own
/// `kept`) survives collections triggered by unrelated allocation happening
/// entirely inside an *inner*, unrelated call (`churn`) — design D2's own
/// claim that the shadow stack is a stack of every active frame, not just
/// the innermost one.
#[test]
fn a_still_active_outer_frames_root_survives_unrelated_allocation_in_an_inner_call() {
    let source = "import { stdout } from std.io;\nclass Holder {\n\
        value: Int32;\n\
        construct(value: Int32) { this.value = value; }\n\
    }\n\n\
    fn churn(n: Int32): Void {\n\
        mut i = 0;\n\
        while i < n {\n\
            mut throwaway = Holder(0);\n\
            i = i + 1;\n\
        }\n\
    }\n\n\
    fn main(): Void {\n\
        mut kept = Holder(999);\n\
        churn(50000);\n\
        stdout.println(kept.value);\n\
    }";

    let output = zirk_with_env(
        source,
        "gc_outer_frame_survives",
        &[("ZIRK_GC_THRESHOLD", "4096")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "999\n",
        "`kept` must survive every collection `churn` triggers, since main's \n\
         own frame — where `kept` is rooted — is still active the entire time"
    );
}

/// An object local to `use_once` becomes unreachable the moment its frame
/// pops (`return`, design D2's `zirk_rt_pop_frame`) — called 200,000 times
/// under a small forced threshold, so the collector must repeatedly notice
/// and reclaim each call's own now-dead `Scratch` while correctly leaving
/// every *other* call's still-in-progress state alone. Same evidence shape
/// and same honest limit as the cycle-churn test above: this proves the
/// program runs correctly to completion under that pressure, not the exact
/// byte count reclaimed — that half is `crates/zirk-runtime/src/collector.rs`'s
/// own `an_object_reachable_only_through_a_pushed_frame_survives` unit test,
/// which directly asserts an object becomes unreachable (and is reclaimed on
/// the next collection) the moment its frame pops.
#[test]
fn an_object_unreachable_after_its_frame_pops_does_not_derail_a_sustained_call_loop() {
    let source = "import { stdout } from std.io;\nclass Scratch {\n\
        value: Int32;\n\
        construct(value: Int32) { this.value = value; }\n\
    }\n\n\
    fn use_once(v: Int32): Int32 {\n\
        mut s = Scratch(v);\n\
        return s.value;\n\
    }\n\n\
    fn main(): Void {\n\
        mut i = 0;\n\
        mut total = 0;\n\
        while i < 200000 {\n\
            total = total + use_once(1);\n\
            i = i + 1;\n\
        }\n\
        stdout.println(total);\n\
    }";

    let output = zirk_with_env(
        source,
        "gc_frame_pop_reclaims",
        &[("ZIRK_GC_THRESHOLD", "4096")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "200000\n");
}

// --- Weak<T> soundness (`fase-4e-weak`, section 5) --------------------------
//
// Same standard as the collector soundness tests above: real `.zrk` programs,
// compiled and run as actual processes, so the weak-clearing pass (design D3)
// is proven end to end through real codegen — not just
// `crates/zirk-runtime/src/collector.rs`'s own synthetic-object unit tests,
// which prove the same properties at the mark/sweep level directly but never
// touch codegen's own `WeakFrom`/`WeakUpgrade`/`WeakIsAlive` lowering.

/// `Weak.from(m)` while `m` is still reachable through its own local:
/// `.upgrade()` returns it and `.is_alive` is `true` (spec scenario "Upgrade
/// while the referent is alive").
#[test]
fn weak_upgrade_and_is_alive_see_a_still_reachable_referent() {
    let source = "import { stdout } from std.io;\nclass Marker { id: Int32; construct(id: Int32) { this.id = id; } }\n\n\
    fn main(): Void {\n\
        mut m: Marker = Marker(42);\n\
        mut w: Weak<Marker> = Weak.from(m);\n\
        stdout.println(w.is_alive);\n\
        match w.upgrade() {\n\
            null => stdout.println(\"gone\");\n\
            found => stdout.println(found.id);\n\
        }\n\
    }";

    let output = zirk_with_env(source, "weak_upgrade_alive", &[]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "true\n42\n");
}

/// The only strong reference to `Marker(7)` is `m`, local to `make`; once
/// `make` returns, nothing but the `Weak<Marker>` handle `main` kept still
/// points at it. A collection forced by a tiny `ZIRK_GC_THRESHOLD` runs while
/// evaluating `stdout.println(0)` — allocating the `String`/formatting work
/// underneath `println` is enough to cross it — after which `.upgrade()`
/// must return `null` and `.is_alive` must be `false` (spec scenario "Weak
/// referent was reclaimed"). This is the load-bearing test of this change:
/// if the weak-clearing pass (design D3) did not really run between mark and
/// sweep, `.upgrade()` would either dereference freed memory or return a
/// stale, dangling pointer instead of `null`.
#[test]
fn weak_upgrade_and_is_alive_see_a_collected_referent_as_gone() {
    let source = "import { stdout } from std.io;\nclass Marker { id: Int32; construct(id: Int32) { this.id = id; } }\n\n\
    fn make(): Weak<Marker> {\n\
        mut m: Marker = Marker(7);\n\
        return Weak.from(m);\n\
    }\n\n\
    fn main(): Void {\n\
        mut w: Weak<Marker> = make();\n\
        // `println`ing an `Int32` never allocates through the collector\n\
        // (`String` conversion is its own allocation path, outside\n\
        // `zirk_rt_alloc`'s reach) — an ordinary object construction is\n\
        // what actually crosses `ZIRK_GC_THRESHOLD` and forces a real\n\
        // mark-sweep collection.\n\
        mut trigger: Marker = Marker(0);\n\
        stdout.println(trigger.id);\n\
        stdout.println(w.is_alive);\n\
        match w.upgrade() {\n\
            null => stdout.println(\"gone\");\n\
            found => stdout.println(found.id);\n\
        }\n\
    }";

    let output = zirk_with_env(
        source,
        "weak_upgrade_collected",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "0\nfalse\ngone\n",
        "once the only strong reference is gone and a collection has run, \n\
         `.upgrade()` must return null and `.is_alive` must be false — the \n\
         weak-clearing pass must have actually run end to end"
    );
}

/// A `Weak<T>` handle does not keep its referent alive by itself (spec: "SHALL
/// NOT keep its referent alive"). `w` stays reachable the entire time (it is
/// `main`'s own local), but `Marker(9)`'s only *strong* reference is `make`'s
/// own local `m`, gone the moment `make` returns. If a `Weak<T>` handle were
/// mistakenly treated as a strong root (the very bug design D2's sentinel
/// descriptor exists to prevent), `.upgrade()` would keep returning the
/// object forever, since `w` never goes out of scope in `main`.
#[test]
fn a_reachable_weak_handle_does_not_keep_its_referent_alive() {
    let source = "import { stdout } from std.io;\nclass Marker { id: Int32; construct(id: Int32) { this.id = id; } }\n\n\
    fn make(): Weak<Marker> {\n\
        mut m: Marker = Marker(9);\n\
        return Weak.from(m);\n\
    }\n\n\
    fn main(): Void {\n\
        mut w: Weak<Marker> = make();\n\
        // See `weak_upgrade_and_is_alive_see_a_collected_referent_as_gone`'s\n\
        // own comment: an object construction, not a `println`, is what\n\
        // actually crosses `ZIRK_GC_THRESHOLD`.\n\
        mut trigger: Marker = Marker(0);\n\
        stdout.println(trigger.id);\n\
        mut stillAlive: Boolean = w.is_alive;\n\
        stdout.println(stillAlive);\n\
    }";

    let output = zirk_with_env(
        source,
        "weak_handle_does_not_root_its_referent",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "0\nfalse\n",
        "the Weak<Marker> handle `w` is still reachable throughout, but its \n\
         referent must be collected anyway once nothing strong reaches it"
    );
}

// --- Clone soundness (`fase-4e-clone`, section 6) ---------------------------
//
// Same standard as the collector/Weak<T> soundness tests above: real `.zrk`
// programs, compiled and run as actual processes, so `zirk_rt_clone`'s
// sharing/cycle/collector-safety guarantees (design D2/D3) are proven end to
// end through real codegen, not just `crates/zirk-runtime/src/clone.rs`'s
// own synthetic-object unit tests.

/// A class with a couple of scalar fields: the clone has independent
/// identity (`is` false against the source) and equal field values.
#[test]
fn clone_of_a_simple_object_has_independent_identity_and_equal_fields() {
    let source = "import { stdout } from std.io;\nclass Point {\n\
        mut x: Int32;\n\
        mut y: Int32;\n\
        construct(x: Int32, y: Int32) { this.x = x; this.y = y; }\n\
    }\n\n\
    fn main(): Void {\n\
        mut a: Point = Point(1, 2);\n\
        mut b: Point = a.clone();\n\
        stdout.println(a is b);\n\
        stdout.println(b.x);\n\
        stdout.println(b.y);\n\
    }";

    let output = zirk_with_env(source, "clone_simple_object", &[]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "false\n1\n2\n");
}

#[test]
fn clone_handles_tuple_nullable_enum_and_union_payloads() {
    let source = "import { stdout } from std.io;\nclass Leaf {\n\
        mut value: Int32;\n\
        construct(value: Int32) { this.value = value; }\n\
    }\n\
    type LeafOrText = Leaf | String;\n\
    enum Envelope { Item(value: Tuple<Leaf?, String>), Empty }\n\
    fn main(): Void {\n\
        mut leaf: Leaf = Leaf(7);\n\
        mut maybe: Leaf? = leaf;\n\
        mut tuple: Tuple<Leaf?, String> = (maybe, \"payload\");\n\
        mut tuple_copy: Tuple<Leaf?, String> = tuple.clone();\n\
        mut envelope: Envelope = Envelope.Item(tuple);\n\
        mut envelope_copy: Envelope = envelope.clone();\n\
        mut union: LeafOrText = leaf;\n\
        mut union_copy: LeafOrText = union.clone();\n\
        stdout.println(tuple_copy[0] is leaf);\n\
        match envelope_copy {\n\
            Envelope.Item(value) => stdout.println(value[0] is leaf);\n\
            Envelope.Empty => stdout.println(\"empty\");\n\
        }\n\
        stdout.println(\"cloned\");\n\
    }";

    let output = zirk_with_env(source, "clone_aggregate_values", &[]);
    assert_eq!(
        output.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(normalize(&output.stdout), "false\nfalse\ncloned\n");
}

/// The spec's own named invariant (`zirk-memory-safety`'s "Deep clone
/// contract", scenario "Graph contains shared child"): `a.left is a.right`
/// before cloning (both fields alias the same child); after `mut b =
/// a.clone()`, `b.left is b.right` must be `true` (the shared child clones
/// to *one* new shared clone, not two independent copies) and `b.left is
/// a.left` must be `false` (the clone never retains an alias to the source).
/// The single most important test in this change.
#[test]
fn clone_preserves_internal_sharing_of_a_shared_child() {
    let source = "import { stdout } from std.io;\nclass Child {\n\
        mut value: Int32;\n\
        construct(value: Int32) { this.value = value; }\n\
    }\n\n\
    class Parent {\n\
        mut left: Child;\n\
        mut right: Child;\n\
        construct(left: Child, right: Child) { this.left = left; this.right = right; }\n\
    }\n\n\
    fn main(): Void {\n\
        mut c: Child = Child(1);\n\
        mut a: Parent = Parent(c, c);\n\
        stdout.println(a.left is a.right);\n\n\
        mut b: Parent = a.clone();\n\
        stdout.println(b.left is b.right);\n\
        stdout.println(b.left is a.left);\n\
    }";

    let output = zirk_with_env(source, "clone_shared_child", &[]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "true\ntrue\nfalse\n",
        "b.left is b.right must be true (one shared clone) and b.left is \n\
         a.left must be false (never an alias back into the source)"
    );
}

/// A cyclic graph (a node whose field points back to itself) clones without
/// stack overflow or an infinite loop, and the cloned cycle points within
/// the new graph, never back into the source graph (spec scenario "Graph
/// contains a cycle").
#[test]
fn clone_of_a_self_referential_cycle_terminates_within_the_new_graph() {
    let source = "import { stdout } from std.io;\nclass Node {\n\
        mut next: Node?;\n\
        construct() { }\n\
    }\n\n\
    fn main(): Void {\n\
        mut a: Node = Node();\n\
        a.next = a;\n\
        stdout.println(a.next is a);\n\n\
        mut b: Node = a.clone();\n\
        match b.next {\n\
            null => stdout.println(\"null\");\n\
            n => {\n\
                stdout.println(n is b);\n\
                stdout.println(n is a);\n\
            }\n\
        }\n\
    }";

    let output = zirk_with_env(source, "clone_cycle", &[]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "true\ntrue\nfalse\n",
        "the cloned cycle must point within the new graph (n is b) and \n\
         never back into the source (n is a must be false)"
    );
}

/// Mutating the clone does not affect the source, and vice versa (the
/// "never retains an alias to a cloned mutable source node" guarantee,
/// observed concretely rather than only through identity comparisons).
#[test]
fn mutating_a_clone_does_not_affect_the_source_or_vice_versa() {
    let source = "import { stdout } from std.io;\nclass Counter {\n\
        mut value: Int32;\n\
        construct(value: Int32) { this.value = value; }\n\
    }\n\n\
    fn main(): Void {\n\
        mut a: Counter = Counter(1);\n\
        mut b: Counter = a.clone();\n\n\
        b.value = 99;\n\
        stdout.println(a.value);\n\
        stdout.println(b.value);\n\n\
        a.value = -1;\n\
        stdout.println(a.value);\n\
        stdout.println(b.value);\n\
    }";

    let output = zirk_with_env(source, "clone_mutation_independence", &[]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "1\n99\n-1\n99\n");
}

/// Forces a collection mid-clone (`ZIRK_GC_THRESHOLD=1`, the same mechanism
/// the collector/`Weak<T>` e2e tests above use) on a chain long enough that
/// cloning it crosses the threshold partway through — confirms the finished
/// clone is fully correct (nothing partially built gets collected), the
/// concrete end-to-end test for `zirk-object-memory`'s own "Deep-clone
/// traversal state is collector-safe for its whole duration" requirement.
#[test]
fn a_collection_forced_mid_clone_does_not_corrupt_the_finished_clone() {
    let source = "import { stdout } from std.io;\nclass Node {\n\
        mut value: Int32;\n\
        mut next: Node?;\n\
        construct(value: Int32) { this.value = value; this.next = null; }\n\
    }\n\n\
    fn build(n: Int32): Node {\n\
        mut head: Node = Node(0);\n\
        mut i: Int32 = 1;\n\
        while i < n {\n\
            mut fresh: Node = Node(i);\n\
            fresh.next = head;\n\
            head = fresh;\n\
            i = i + 1;\n\
        }\n\
        return head;\n\
    }\n\n\
    fn sum(start: Node): Int32 {\n\
        mut total: Int32 = 0;\n\
        mut current: Node? = start;\n\
        while true {\n\
            match current {\n\
                null => { return total; }\n\
                n => {\n\
                    total = total + n.value;\n\
                    current = n.next;\n\
                }\n\
            }\n\
        }\n\
        return total;\n\
    }\n\n\
    fn main(): Void {\n\
        mut a: Node = build(200);\n\
        mut b: Node = a.clone();\n\
        stdout.println(sum(a));\n\
        stdout.println(sum(b));\n\
        stdout.println(a is b);\n\
    }";

    let output = zirk_with_env(
        source,
        "clone_gc_mid_clone",
        &[("ZIRK_GC_THRESHOLD", "256")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "19900\n19900\nfalse\n",
        "the clone must be complete and correct even though a collection \n\
         was forced partway through building it"
    );
}

#[test]
fn completed_clone_releases_temporary_roots_after_returning_weak_handle() {
    let source = r#"import { stdout } from std.io;
class Payload {
    mut value: Int32;
    construct(value: Int32) { this.value = value; }
}
fn weak_of_clone(source: Payload): Weak<Payload> {
    mut cloned: Payload = source.clone();
    return Weak.from(cloned);
}
fn main(): Void {
    mut original: Payload = Payload(42);
    mut weak: Weak<Payload> = weak_of_clone(original);
    mut index: Int32 = 0;
    while index < 64 {
        mut temporary: Payload = Payload(index);
        index = index + 1;
    }
    stdout.println(original.value.to_string());
    stdout.println(weak.is_alive.to_string());
}
main();"#;

    let output = zirk_with_env(
        source,
        "completed_clone_releases_temporary_roots",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "42\nfalse\n");
}

#[test]
fn map_held_clone_survives_forced_gc_and_preserves_the_original_entry() {
    let source = r#"import { stdout } from std.io;
class Node {
    mut value: Int32;
    mut next: Node?;
    construct(value: Int32) { this.value = value; this.next = null; }
}
fn build(n: Int32): Node {
    mut head: Node = Node(0);
    mut i: Int32 = 1;
    while i < n {
        mut fresh: Node = Node(i);
        fresh.next = head;
        head = fresh;
        i = i + 1;
    }
    return head;
}
fn sum(start: Node): Int32 {
    mut total: Int32 = 0;
    mut current: Node? = start;
    while true {
        match current {
            null => { return total; }
            node => {
                total = total + node.value;
                current = node.next;
            }
        }
    }
    return total;
}
fn main(): Void {
    mut values: Map<Int32, Node> = Map();
    values.set(1, build(120));
    mut original: Node = values.get(1) ?? Node(-1);
    mut cloned: Node = original.clone();
    cloned.value = -1;
    stdout.println(sum(original).to_string());
    stdout.println(sum(cloned).to_string());
    stdout.println(sum(values.get(1) ?? Node(-2)).to_string());
    stdout.println((original is cloned).to_string());
}
main();"#;

    let output = zirk_with_env(source, "map_held_clone_gc", &[("ZIRK_GC_THRESHOLD", "256")]);
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "7140\n7020\n7140\nfalse\n",
        "the Map must retain the source graph while Clone roots its partially built copy"
    );
}

/// A class with a `Pointer<T>` field fails to compile `.clone()` with a
/// diagnostic naming that field (spec scenario "Graph reaches a non-Clone
/// member").
#[test]
fn clone_of_a_class_reaching_a_pointer_field_is_rejected_at_compile_time() {
    let source = "import { stdout } from std.io;\nclass Holder {\n\
        mut p: Pointer<Int32>;\n\
        construct(p: Pointer<Int32>) { this.p = p; }\n\
    }\n\n\
    fn main(): Void {\n\
        mut x: Int32 = 1;\n\
        unsafe {\n\
            mut h: Holder = Holder(Pointer.from(x));\n\
            mut clone: Holder = h.clone();\n\
        }\n\
    }";

    let output = zirk_with_env(source, "clone_rejects_pointer_field", &[]);

    assert_ne!(output.status, 0, "a Pointer<T> field must reject Clone");
    assert!(
        output.stderr.contains("E0450"),
        "stderr:\n{}",
        output.stderr
    );
    assert!(output.stderr.contains("p"), "stderr:\n{}", output.stderr);
}

#[test]
fn json_pretty_serialization_runs_with_bounded_defaults() {
    let source = corpus("valid").join("json_stringify_pretty_dynamic.zrk");
    let output = zirk("run", &source, "json_stringify_pretty_dynamic", &[]);
    assert_eq!(
        output.status, 0,
        "pretty JSON serialization failed:\n{}",
        output.stderr
    );
    assert_eq!(
        normalize(&output.stdout),
        include_str!("corpus/valid/json_stringify_pretty_dynamic.out")
    );
}

#[test]
fn json_canonicalization_sorts_keys_and_rejects_out_of_domain_numbers() {
    let source = corpus("valid").join("json_canonicalize_dynamic.zrk");
    let output = zirk("run", &source, "json_canonicalize_dynamic", &[]);
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        include_str!("corpus/valid/json_canonicalize_dynamic.out")
    );
}

#[test]
fn public_json_stream_reader_and_writer_obey_chunk_and_document_limits() {
    let source = corpus("valid").join("json_streaming_public_api.zrk");
    let output = zirk("run", &source, "json_streaming_public_api", &[]);
    assert_eq!(
        output.status, 0,
        "public JSON stream API failed:\n{}",
        output.stderr
    );
    assert_eq!(
        normalize(&output.stdout),
        include_str!("corpus/valid/json_streaming_public_api.out")
    );
}

#[test]
fn public_json_stream_writer_applies_async_file_backpressure() {
    use std::fs;

    let project = workspace("public_json_stream_writer_async");
    let home = workspace("public_json_stream_writer_async_home");
    fs::create_dir_all(project.join("src/data")).unwrap();
    let output_path = project.join("src/data/result.json");
    fs::write(&output_path, "").unwrap();
    fs::write(
        project.join(".zkinit"),
        "project { name: \"json.stream.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.write; }\n",
    )
    .unwrap();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
            filesystem_write: [output_path
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .into_owned()]
            .into(),
            ..Default::default()
        }),
    );
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { JSONLimits } from std.json;
import { JSONStreamChunk, JSONStreamError, JSONStreamWriter } from std.json;
import { File } from std.fs;
import { Path } from std.path;
import { stdout } from std.io;

fn main(): Void {
    inmut value: Object = { ok: true };
    concurrent {
        match JSONStreamWriter.create(value, 4, JSONLimits.defaults()) {
            Error(_) => stdout.println("stream write failed");
            Ok(writer) => {
                mut first = true;
                mut done = false;
                mut failed = false;
                while !done {
                    match writer.next_chunk() {
                        JSONStreamChunk.Data(text) => {
                            if first {
                                match File.write_text_async(Path.of("src/data/result.json"), text) {
                                    Ok(_) => {}
                                    Error(_) => { failed = true; done = true; }
                                };
                            } else {
                                match File.append_text_async(Path.of("src/data/result.json"), text) {
                                    Ok(_) => {}
                                    Error(_) => { failed = true; done = true; }
                                };
                            }
                            first = false;
                        }
                        JSONStreamChunk.End => { done = true; }
                        JSONStreamChunk.Error(_) => { failed = true; done = true; }
                    };
                }
                if failed {
                    stdout.println("stream write failed");
                } else {
                    stdout.println("stream write complete");
                }
            }
        };
    }
}
"#,
    )
    .unwrap();

    let mut command = TestCommand::new(compiler());
    command.args(["run", "src/main.zrk"]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let output = command.output().expect("run the async JSON stream writer");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "stream write complete\n"
    );
    assert_eq!(
        fs::read_to_string(project.join("src/data/result.json")).unwrap(),
        "{\"ok\":true}"
    );
}

#[test]
fn bundled_std_http_post_json_value_serializes_and_sends_json_media_type() {
    use std::io::{BufRead, BufReader, Read};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, "POST / HTTP/1.1\r\n");
            let mut length = 0usize;
            let mut has_json_content_type = false;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
                let normalized = header.to_ascii_lowercase();
                if let Some(value) = normalized.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                has_json_content_type |= normalized.starts_with("content-type: application/json");
            }
            assert!(has_json_content_type);
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            assert_eq!(body, b"true");
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        }
    });

    let project = workspace("approved_std_http_post_json");
    let home = workspace("approved_std_http_post_json_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.post-json.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTP, HTTPBody, HTTPJsonSerializable, URL }} from std.http;
import {{ stdout }} from std.io;
class JsonFlag implements HTTPJsonSerializable<JsonFlag> {{
    value: Boolean;
    construct(value: Boolean) {{ this.value = value; }}
    static to_json(value: JsonFlag): Result<String, String> {{
        if value.value {{ return Ok("true"); }}
        return Error("serialization rejected");
    }}
}}
             fn main(): Void {{
    match URL.parse("http://127.0.0.1:{}") {{
        Ok(url) => {{
            match HTTP.post_json(url, "not-json") {{
                Ok(_) => stdout.println("invalid JSON accepted");
                Error(_) => stdout.println("invalid JSON rejected");
            }}
            match HTTP.post_json_value<JsonFlag>(url, JsonFlag(false)) {{
                Ok(_) => stdout.println("serialization error accepted");
                Error(_) => stdout.println("serialization error rejected");
            }}
            match HTTP.post_json_value<JsonFlag>(url, JsonFlag(true)) {{
                Ok(response) => stdout.println(response.status_code());
                Error(_) => stdout.println("JSON post failed");
            }}
            match HTTP.post_body(url, HTTPBody.Json("true")) {{
                Ok(response) => stdout.println(response.status_code());
                Error(_) => stdout.println("JSON body variant failed");
            }}
        }}
        Error(_) => stdout.println("invalid URL");
    }}
}}"#,
            address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "invalid JSON rejected\nserialization error rejected\n200\n200\n"
    );
    server.join().unwrap();
}

#[test]
fn bundled_http_form_builder_encodes_and_sends_a_bounded_request_body() {
    use std::io::{BufRead, BufReader, Read};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "POST / HTTP/1.1\r\n");
        let mut length = 0usize;
        let mut has_form_content_type = false;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
            let normalized = header.to_ascii_lowercase();
            if let Some(value) = normalized.strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
            has_form_content_type |=
                normalized.starts_with("content-type: application/x-www-form-urlencoded");
        }
        assert!(has_form_content_type);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        assert_eq!(body, b"q=hello+world&tag=a%2Bb&tag=%E4%BA%8C");
        reader
            .into_inner()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();

        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "POST / HTTP/1.1\r\n");
        let mut length = 0usize;
        let mut has_multipart_content_type = false;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
            let normalized = header.to_ascii_lowercase();
            if let Some(value) = normalized.strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
            has_multipart_content_type |= normalized
                .starts_with("content-type: multipart/form-data; boundary=\"zirk-boundary\"");
        }
        assert!(has_multipart_content_type);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let mut expected = b"--zirk-boundary\r\nContent-Disposition: form-data; name=\"upload\"; filename=\"sample.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n".to_vec();
        expected.extend_from_slice(&[0, 0xff, b'\r', b'\n']);
        expected.extend_from_slice(b"\r\n--zirk-boundary--\r\n");
        assert_eq!(body, expected);
        reader
            .into_inner()
            .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });

    let project = workspace("approved_std_http_form_builder");
    let home = workspace("approved_std_http_form_builder_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.form-builder.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
        r#"import {{ HTTP, HTTPBody, HTTPError, HTTPFormData, HTTPMultipartBuilder, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    mut capped = HTTPFormData.create();
    mut field_index: Int32 = 0;
    while field_index < 256 {{
        match capped.add("field", "value") {{
            Ok(_) => {{ }}
            Error(_) => {{ stdout.println("field rejected too early"); return; }}
        }}
        field_index += 1;
    }}
    match capped.add("overflow", "value") {{
        Error(error) => stdout.println(error.to_string());
        Ok(_) => stdout.println("field limit missing");
    }}
    mut form = HTTPFormData.create();
    match form.add("q", "hello world") {{ Ok(_) => {{ }} Error(error) => {{ stdout.println(error.to_string()); return; }} }}
    match form.add("tag", "a+b") {{ Ok(_) => {{ }} Error(error) => {{ stdout.println(error.to_string()); return; }} }}
    match form.add("tag", "二") {{ Ok(_) => {{ }} Error(error) => {{ stdout.println(error.to_string()); return; }} }}
    match URL.parse("http://127.0.0.1:{}/") {{
        Ok(url) => match HTTP.post_body(url, HTTPBody.Form(form)) {{
            Ok(response) => stdout.println(response.status_code());
            Error(error) => stdout.println(error.to_string());
        }}
        Error(_) => stdout.println("invalid URL");
    }}
    mut multipart = HTTPMultipartBuilder.create();
    match multipart.add("upload", [0 as Byte, 255 as Byte, 13 as Byte, 10 as Byte], "sample.bin", "application/octet-stream") {{
        Error(error) => {{ stdout.println(error.to_string()); return; }}
        Ok(_) => {{ }}
    }}
    match URL.parse("http://127.0.0.1:{}/") {{
        Ok(url) => match HTTP.post_body(url, HTTPBody.Multipart(multipart, "zirk-boundary")) {{
            Ok(response) => stdout.println(response.status_code());
            Error(error) => stdout.println(error.to_string());
        }}
        Error(_) => stdout.println("invalid URL");
    }}
}}"#,
            address.port(),
            address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run compiled URL-encoded form request");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        normalize(&String::from_utf8_lossy(&output.stdout)),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "TooManyFields\n200\n201\n"
    );
    server.join().unwrap();
}

#[test]
fn standard_http_form_encoder_checks_the_expanded_body_limit() {
    let source = r#"import { HTTPFormData } from std.http;
import { stdout } from std.io;
fn main(): Void {
    mut exact = HTTPFormData.create();
    match exact.add("a" * 1048575, "") {
        Error(error) => { stdout.println(error.to_string()); return; }
        Ok(_) => { }
    }
    stdout.println("exact added");
    match exact.encode_urlencoded() {
        Ok(bytes) => stdout.println(bytes.length);
        Error(error) => stdout.println(error.to_string());
    }
    stdout.println("exact encoded");

    mut expanded = HTTPFormData.create();
    match expanded.add("/" * 349526, "") {
        Error(error) => { stdout.println(error.to_string()); return; }
        Ok(_) => { }
    }
    stdout.println("expanded added");
    match expanded.encode_urlencoded() {
        Ok(_) => stdout.println("expanded limit missing");
        Error(error) => stdout.println(error.to_string());
    }
}"#;
    let output = crate_of("http_form_encoder_expanded_limit", &[("main.zrk", source)]);

    assert_eq!(
        output.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        output.stdout, output.stderr
    );
    assert_eq!(
        normalize(&output.stdout),
        "exact added\n1048576\nexact encoded\nexpanded added\nBodyTooLarge\n"
    );
}

#[test]
fn bundled_http_sse_client_returns_typed_events_and_reconnect_metadata() {
    use std::io::{BufRead, BufReader, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let body = b": keepalive\nevent: update\nid: cursor-2\nretry: 100\ndata: one\ndata: continued\n\ndata: two\n\n";
    let server = std::thread::spawn(move || {
        for request_index in 0..6 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, "GET /events HTTP/1.1\r\n");
            let mut last_event_id = String::new();
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if line.to_ascii_lowercase().starts_with("last-event-id: ") {
                    last_event_id = line[15..].trim().to_owned();
                }
            }
            let expected_last_event_id = match request_index {
                0 => "",
                1 => "cursor-2",
                2 => "",
                3 => "auto-1",
                _ => "",
            };
            assert_eq!(last_event_id, expected_last_event_id);
            let response_body = if request_index == 0 {
                &body[..]
            } else if request_index == 1 {
                &b"id: cursor-3\ndata: resumed\n\n"[..]
            } else if request_index == 2 {
                &b": auto keepalive\nretry: 0\nid: auto-1\ndata: automatic\n\n"[..]
            } else if request_index == 3 {
                &b"id: auto-2\ndata: resumed automatically\n\n"[..]
            } else {
                &b""[..]
            };
            let status = if request_index == 5 {
                "204 No Content"
            } else {
                "200 OK"
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: text/event-stream; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response_body.len()
            )
            .unwrap();
            for fragment in response_body.chunks(3) {
                stream.write_all(fragment).unwrap();
            }
        }
    });

    let project = workspace("bundled_std_http_sse_client");
    let home = workspace("bundled_std_http_sse_client_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.sse.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTPEventPoll, HTTPEventStream, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match URL.parse("http://127.0.0.1:{}/events") {{
        Error(_) => stdout.println("invalid url");
        Ok(url) => match HTTPEventStream.connect(url) {{
            Error(error) => stdout.println(error.to_string());
            Ok(stream) => {{
                match stream.next_event() {{
                    Error(error) => stdout.println("first:" + error.to_string());
                    Ok(poll) => match poll {{
                        HTTPEventPoll.End => stdout.println("missing first event");
                        HTTPEventPoll.Event(value) => {{
                            stdout.println(value.event_type() + ":" + value.data() + ":" + value.last_event_id());
                            match value.retry_ms() {{ null => stdout.println("no retry"); retry => stdout.println(retry); }}
                        }}
                    }};
                }}
                stdout.println(stream.heartbeat_count());
                match stream.next_event() {{
                    Error(error) => stdout.println("second:" + error.to_string());
                    Ok(poll) => match poll {{
                        HTTPEventPoll.End => stdout.println("missing second event");
                        HTTPEventPoll.Event(value) => stdout.println(value.event_type() + ":" + value.data() + ":" + value.last_event_id());
                    }};
                }}
                match stream.next_event() {{
                    Error(error) => stdout.println("end:" + error.to_string());
                    Ok(poll) => match poll {{
                        HTTPEventPoll.End => stdout.println("end");
                        HTTPEventPoll.Event(value) => stdout.println("unexpected extra event:" + value.data());
                    }};
                }}
                stdout.println(stream.close());
                match HTTPEventStream.reconnect(url, "cursor-2\nInjected: yes") {{
                    Error(error) => stdout.println("invalid-id:" + error.to_string());
                    Ok(invalid) => {{ stdout.println("injected-id-accepted"); invalid.close(); }}
                }}
                match HTTPEventStream.reconnect(url, "cursor-2") {{
                    Error(error) => stdout.println("reconnect:" + error.to_string());
                    Ok(resumed) => match resumed.next_event() {{
                        Error(error) => stdout.println("resumed:" + error.to_string());
                        Ok(poll) => match poll {{
                            HTTPEventPoll.End => stdout.println("missing resumed event");
                            HTTPEventPoll.Event(value) => stdout.println(value.event_type() + ":" + value.data() + ":" + value.last_event_id());
                        }};
                    }}
                }}
                match HTTPEventStream.connect_with_reconnect(url) {{
                    Error(error) => stdout.println("auto-connect:" + error.to_string());
                    Ok(auto) => {{
                        match auto.next_event() {{
                            Error(error) => stdout.println("auto-first:" + error.to_string());
                            Ok(poll) => match poll {{ HTTPEventPoll.End => stdout.println("auto-missing first"); HTTPEventPoll.Event(value) => stdout.println(value.data()); }};
                        }}
                        stdout.println(auto.heartbeat_count());
                        match auto.next_event() {{
                            Error(error) => stdout.println("auto-second:" + error.to_string());
                            Ok(poll) => match poll {{ HTTPEventPoll.End => stdout.println("auto-missing second"); HTTPEventPoll.Event(value) => stdout.println(value.data()); }};
                        }}
                        stdout.println(auto.heartbeat_count());
                        _ = auto.close();
                        stdout.println("auto closed");
                    }}
                }}
                match HTTPEventStream.connect_with_reconnect(url) {{
                    Error(error) => stdout.println("no-content:" + error.to_string());
                    Ok(finished) => match finished.next_event() {{
                        Error(error) => stdout.println("no-content:" + error.to_string());
                        Ok(poll) => match poll {{ HTTPEventPoll.End => stdout.println("no-content stopped"); HTTPEventPoll.Event(value) => stdout.println("unexpected:" + value.data()); }};
                    }}
                }}
            }}
        }}
    }}
}}"#,
            address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run compiled-Zirk SSE client");
    assert!(
        output.status.success(),
        "status: {}; stdout: {}; stderr: {}",
        output.status,
        normalize(&String::from_utf8_lossy(&output.stdout)),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "update:one\ncontinued:cursor-2\n100\n1\nmessage:two:cursor-2\nend\ntrue\ninvalid-id:Protocol\nmessage:resumed:cursor-3\nautomatic\n1\nresumed automatically\n1\nauto closed\nno-content stopped\n"
    );
    server.join().unwrap();
}

#[test]
fn bundled_http_streaming_post_sends_bounded_chunks_with_backpressure() {
    use std::io::{BufRead, BufReader, Read};

    fn read_chunked_upload(
        listener: &std::net::TcpListener,
        expected_method: &str,
        expected_content_type: &str,
        expected_body: &[u8],
    ) {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, format!("{expected_method} /upload HTTP/1.1\r\n"));
        let mut chunked = false;
        let mut content_type = false;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
            let normalized = header.to_ascii_lowercase();
            chunked |= normalized.starts_with("transfer-encoding: chunked");
            content_type |= normalized.starts_with(&format!(
                "content-type: {}",
                expected_content_type.to_ascii_lowercase()
            ));
        }
        assert!(chunked, "streamed HTTP/1.1 upload must use chunked framing");
        assert!(content_type);
        let mut body = Vec::new();
        loop {
            let mut size = String::new();
            reader.read_line(&mut size).unwrap();
            let size = usize::from_str_radix(size.trim(), 16).unwrap();
            if size == 0 {
                let mut trailing = String::new();
                reader.read_line(&mut trailing).unwrap();
                assert_eq!(trailing, "\r\n");
                break;
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader.read_exact(&mut body[start..]).unwrap();
            let mut crlf = [0; 2];
            reader.read_exact(&mut crlf).unwrap();
            assert_eq!(&crlf, b"\r\n");
        }
        assert_eq!(body, expected_body);
        reader
            .into_inner()
            .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    }

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        read_chunked_upload(
            &listener,
            "POST",
            "application/octet-stream",
            &[b"first-".as_slice(), &[0, 255], b"last"].concat(),
        );
        read_chunked_upload(&listener, "QUERY", "application/json", b"query");
        read_chunked_upload(&listener, "M-SEARCH", "application/octet-stream", b"search");
    });

    let project = workspace("approved_std_http_streaming_post");
    let home = workspace("approved_std_http_streaming_post_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.streaming.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTP, HTTPBody, HTTPHeaders, HTTPMethod, HTTPStreamProducerError, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    mut headers = HTTPHeaders.create();
    match headers.add("content-type", "application/octet-stream") {{
        Error(_) => {{ stdout.println("header failed"); return; }}
        Ok(_) => {{ }}
    }}
    match URL.parse("http://127.0.0.1:{}/upload") {{
        Error(_) => stdout.println("invalid URL");
        Ok(url) => match HTTP.post_body(url, HTTPBody.Stream(headers, (index: UInt64): Array<Byte> => match index as Int32 {{
            0 => [102 as Byte, 105 as Byte, 114 as Byte, 115 as Byte, 116 as Byte, 45 as Byte];
            1 => [0 as Byte, 255 as Byte];
            2 => [108 as Byte, 97 as Byte, 115 as Byte, 116 as Byte];
            _ => {{ mut empty: Array<Byte> = Array(0); empty; }};
        }})) {{
            Error(error) => {{ stdout.println(error.to_string()); false; }}
            Ok(response) => {{ stdout.println(response.status_code()); response.close(); }}
        }}
    }}
    mut query_headers = HTTPHeaders.create();
    match query_headers.add("content-type", "application/json") {{
        Error(_) => {{ stdout.println("query header failed"); return; }}
        Ok(_) => {{ }}
    }}
    match URL.parse("http://127.0.0.1:{}/upload") {{
        Error(_) => stdout.println("invalid QUERY URL");
        Ok(url) => match HTTP.request_stream_result(HTTPMethod.Query, url, query_headers, (index: UInt64): Result<Array<Byte>, HTTPStreamProducerError> => match index as Int32 {{
            0 => Ok<Array<Byte>, HTTPStreamProducerError>([113 as Byte, 117 as Byte, 101 as Byte, 114 as Byte, 121 as Byte]);
            _ => {{ mut empty: Array<Byte> = Array(0); Ok<Array<Byte>, HTTPStreamProducerError>(empty); }};
        }}) {{
            Error(error) => {{ stdout.println(error.to_string()); false; }}
            Ok(response) => {{ stdout.println(response.status_code()); response.close(); }}
        }}
    }}
    match URL.parse("http://127.0.0.1:{}/upload") {{
        Error(_) => stdout.println("invalid extension URL");
        Ok(url) => match HTTP.request_stream_named("M-SEARCH", url, headers, (index: UInt64): Array<Byte> => match index as Int32 {{
            0 => [115 as Byte, 101 as Byte, 97 as Byte, 114 as Byte, 99 as Byte, 104 as Byte];
            _ => {{ mut empty: Array<Byte> = Array(0); empty; }};
        }}) {{
            Error(error) => {{ stdout.println(error.to_string()); false; }}
            Ok(response) => {{ stdout.println(response.status_code()); response.close(); }}
        }}
    }}
    match URL.parse("http://127.0.0.1:{}/upload") {{
        Error(_) => stdout.println("invalid validation URL");
        Ok(url) => match HTTP.request_stream_named("BAD METHOD", url, headers, (index: UInt64): Array<Byte> => match index as Int32 {{
            _ => {{ mut empty: Array<Byte> = Array(0); empty; }};
        }}) {{
            Error(error) => {{ stdout.println(error.to_string()); false; }}
            Ok(response) => {{ stdout.println("invalid method connected"); response.close(); }}
        }}
    }}
}}"#,
            address.port(),
            address.port(),
            address.port(),
            address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run compiled streaming HTTP upload");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        normalize(&String::from_utf8_lossy(&output.stdout)),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "201\n201\n201\nInvalidArgument\n"
    );
    server.join().unwrap();
}

#[test]
fn http_stream_producer_errors_are_typed_and_abort_before_connecting() {
    use std::io::Read;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let failure_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let failure_address = failure_listener.local_addr().unwrap();
    let failure_server = std::thread::spawn(move || {
        let (mut stream, _) = failure_listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        stream.read_to_end(&mut request).unwrap();
        request
    });
    let project = workspace("http_stream_producer_errors");
    let home = workspace("http_stream_producer_errors_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"http.stream.producer-errors.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\", \"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port(),
            failure_address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTP, HTTPError, HTTPHeaders, HTTPMethod, HTTPStreamProducerError, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    mut headers = HTTPHeaders.create();
    match URL.parse("http://127.0.0.1:{}/upload") {{
        Error(_) => stdout.println("invalid URL");
        Ok(url) => {{
            match HTTP.request_stream_result(HTTPMethod.Post, url, headers, (index: UInt64): Result<Array<Byte>, HTTPStreamProducerError> => Error<Array<Byte>, HTTPStreamProducerError>(HTTPStreamProducerError.Cancelled)) {{
                Error(error) => match error {{ HTTPError.Cancelled => stdout.println("cancelled"); _ => stdout.println("wrong cancellation error"); }}
                Ok(response) => {{ stdout.println("unexpected response"); response.close(); }}
            }}
            match HTTP.request_stream_named_result("PURGE", url, headers, (index: UInt64): Result<Array<Byte>, HTTPStreamProducerError> => Error<Array<Byte>, HTTPStreamProducerError>(HTTPStreamProducerError.Failed)) {{
                Error(error) => match error {{ HTTPError.Transport => stdout.println("producer failed"); _ => stdout.println("wrong producer error"); }}
                Ok(response) => {{ stdout.println("unexpected response"); response.close(); }}
            }}
        }}
    }}
    match URL.parse("http://127.0.0.1:{}/upload") {{
        Error(_) => stdout.println("invalid failure URL");
        Ok(url) => match HTTP.request_stream_result(HTTPMethod.Post, url, headers, (index: UInt64): Result<Array<Byte>, HTTPStreamProducerError> => match index as Int32 {{
            0 => Ok<Array<Byte>, HTTPStreamProducerError>([97 as Byte, 98 as Byte, 99 as Byte]);
            _ => Error<Array<Byte>, HTTPStreamProducerError>(HTTPStreamProducerError.Failed);
        }}) {{
            Error(error) => match error {{ HTTPError.Transport => stdout.println("midstream failed"); _ => stdout.println("wrong midstream error"); }}
            Ok(response) => {{ stdout.println("unexpected midstream response"); response.close(); stdout.println("closed"); }}
        }}
    }}
}}"#,
            address.port(),
            failure_address.port()
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run streaming producer error fixture");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        normalize(&String::from_utf8_lossy(&output.stdout)),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "cancelled\nproducer failed\nmidstream failed\n"
    );
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
    let request = failure_server.join().unwrap();
    if !request.is_empty() {
        assert!(request.starts_with(b"POST /upload HTTP/1.1\r\n"));
        assert!(
            request
                .windows(b"Transfer-Encoding: chunked\r\n".len())
                .any(|window| window.eq_ignore_ascii_case(b"Transfer-Encoding: chunked\r\n"))
        );
        assert!(!request.ends_with(b"0\r\n\r\n"));
    }
}

#[test]
fn buffered_http_response_can_transfer_its_one_shot_body_to_streaming_reader() {
    use std::io::Read;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 1024];
        let read = stream.read(&mut request).unwrap();
        assert!(String::from_utf8_lossy(&request[..read]).starts_with("GET / HTTP/1.1\r\n"));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello")
            .unwrap();
    });

    let project = workspace("approved_std_http_buffered_to_stream");
    let home = workspace("approved_std_http_buffered_to_stream_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.buffered-to-stream.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ HTTP, HTTPError, HTTPStreamChunk, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match URL.parse("http://127.0.0.1:{}/") {{
        Error(_) => stdout.println("invalid URL");
        Ok(url) => match HTTP.get(url) {{
            Error(error) => stdout.println(error.to_string());
            Ok(response) => {{
                stdout.println(response.status_code());
                match response.read_chunk(0) {{
                    HTTPStreamChunk.Error(error) => match error {{
                        HTTPError.InvalidArgument => stdout.println("invalid buffered chunk size");
                        _ => stdout.println("wrong buffered chunk error");
                    }}
                    _ => stdout.println("invalid buffered chunk size accepted");
                }}
                match response.stream() {{
                    Error(error) => stdout.println(error.to_string());
                    Ok(stream) => {{
                        match response.bytes() {{
                            Error(error) => match error {{
                                HTTPError.BodyConsumed => stdout.println("body consumed");
                                _ => stdout.println("wrong body error");
                            }}
                            Ok(_) => stdout.println("buffered body still readable");
                        }}
                        match stream.read_chunk(2) {{
                            HTTPStreamChunk.Bytes(part) => {{ stdout.println(part.length); stdout.println(part[0]); stdout.println(part[1]); }}
                            HTTPStreamChunk.End => stdout.println("early EOF");
                            HTTPStreamChunk.Error(_) => stdout.println("read failed");
                        }}
                        match stream.read_chunk(2) {{
                            HTTPStreamChunk.Bytes(part) => {{ stdout.println(part.length); stdout.println(part[0]); stdout.println(part[1]); }}
                            HTTPStreamChunk.End => stdout.println("early EOF");
                            HTTPStreamChunk.Error(_) => stdout.println("read failed");
                        }}
                        match stream.read_chunk(2) {{
                            HTTPStreamChunk.Bytes(part) => {{ stdout.println(part.length); stdout.println(part[0]); }}
                            HTTPStreamChunk.End => stdout.println("early EOF");
                            HTTPStreamChunk.Error(_) => stdout.println("read failed");
                        }}
                        match stream.read_chunk(2) {{
                            HTTPStreamChunk.Bytes(_) => stdout.println("extra bytes");
                            HTTPStreamChunk.End => stdout.println("stream EOF");
                            HTTPStreamChunk.Error(_) => stdout.println("read failed");
                        }}
                        stream.close();
                        stdout.println("stream closed");
                    }}
                }}
            }}
        }}
    }}
}}"#,
            address.port()
        ),
    )
    .unwrap();
    seed_exact_test_consent(&project, &home);
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run buffered response stream transfer");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        normalize(&String::from_utf8_lossy(&output.stdout)),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "200\ninvalid buffered chunk size\nbody consumed\n2\n104\n101\n2\n108\n108\n1\n111\nstream EOF\nstream closed\n"
    );
    server.join().unwrap();
}

#[test]
fn cancelling_structured_task_aborts_streaming_http_upload() {
    use std::io::{BufRead, BufReader, Read};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "POST /upload HTTP/1.1\r\n");
        let mut chunked = false;
        loop {
            line.clear();
            let count = reader.read_line(&mut line).unwrap();
            assert_ne!(count, 0, "request headers ended unexpectedly");
            if line == "\r\n" {
                break;
            }
            chunked |= line.eq_ignore_ascii_case("transfer-encoding: chunked\r\n");
        }
        assert!(chunked);
        line.clear();
        reader.read_line(&mut line).unwrap();
        assert_eq!(usize::from_str_radix(line.trim(), 16).unwrap(), 4);
        let mut data = [0; 4];
        reader.read_exact(&mut data).unwrap();
        assert_eq!(&data, b"part");
        let mut crlf = [0; 2];
        reader.read_exact(&mut crlf).unwrap();
        assert_eq!(&crlf, b"\r\n");
        line.clear();
        let _ = reader.read_line(&mut line).unwrap();
        line
    });

    let project = workspace("http_stream_upload_task_cancel");
    let home = workspace("http_stream_upload_task_cancel_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join(".zkinit"), format!(
        "project \"http.stream.cancel.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n", address.port())).unwrap();
    write_entry(project.join("src/main.zrk"), format!(r#"import {{ HTTP, HTTPError, HTTPHeaders, URL }} from std.http;
import {{ stdout }} from std.io;
fn upload(endpoint: String): Void {{
    mut headers = HTTPHeaders.create();
    match URL.parse(endpoint) {{
        Error(_) => stdout.println("invalid URL");
        Ok(url) => match HTTP.post_stream(url, headers, (index: UInt64): Array<Byte> => match index as Int32 {{
            0 => [112 as Byte, 97 as Byte, 114 as Byte, 116 as Byte];
            _ => {{ Timer.sleep(10000ms); mut empty: Array<Byte> = Array(0); empty; }};
        }}) {{
            Error(error) => {{ match error {{ HTTPError.Cancelled => stdout.println("request cancelled"); _ => stdout.println("request stopped"); }} false; }}
            Ok(response) => {{ stdout.println("unexpected response"); response.close(); }}
        }}
    }}
}}
fn cancel_upload(request_job: Job<Void>): Boolean {{
    Timer.sleep(500ms);
    request_job.cancel();
    return true;
}}
fn main(): Void {{
    concurrent {{
        inmut request_job = spawn upload("http://127.0.0.1:{}/upload");
        inmut cancelled: Boolean = cancel_upload(request_job);
        _ = request_job;
    }}
    stdout.println("upload task joined");
}}"#, address.port())).unwrap();

    seed_exact_test_consent(&project, &home);
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "status {}; stdout {}; stderr {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(normalize(&String::from_utf8_lossy(&output.stdout)).ends_with("upload task joined\n"));
    let next_frame = server.join().unwrap();
    assert!(
        next_frame.is_empty(),
        "cancelled upload wrote another chunk: {next_frame:?}; child stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn bundled_http_multipart_builder_encodes_binary_parts_with_bounded_metadata() {
    let project = workspace("http_multipart_builder");
    let source = project.join("multipart.zrk");
    let expected_body = b"--zirk-boundary\r\nContent-Disposition: form-data; name=\"upload\"; filename=\"sample.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n\0\xff\r\n\r\n--zirk-boundary--\r\n";
    let expected_bytes = expected_body
        .iter()
        .map(|byte| format!("{byte} as Byte"))
        .collect::<Vec<_>>()
        .join(", ");
    let program = r#"import { HTTP, HTTPError, HTTPMultipartBuilder, URL } from std.http;
import { stdout } from std.io;
fn main(): Void {
    mut builder = HTTPMultipartBuilder.create();
    mut payload: Array<Byte> = [0, 255, 13, 10];
    match builder.add("upload", payload, "sample.bin", "application/octet-stream") {
        Ok(_) => stdout.println("added");
        Error(error) => { stdout.println(error.to_string()); return; }
    }
    match builder.encode("zirk-boundary") {
        Ok(body) => {
            stdout.println(body.length);
            stdout.println(body[0] as Int32);
            stdout.println(body[body.length - 1] as Int32);
            mut expected: Array<Byte> = [EXPECTED_BYTES];
            mut matches_wire = body.length == expected.length;
            mut wire_index: UInt64 = 0;
            while matches_wire && wire_index < body.length {
                matches_wire = body[wire_index] == expected[wire_index];
                wire_index += 1;
            }
            if matches_wire { stdout.println("wire exact"); }
            else { stdout.println("wire mismatch"); }
        }
        Error(error) => stdout.println(error.to_string());
    }
    mut invalid = HTTPMultipartBuilder.create();
    match invalid.add("field\r\nX-Evil: yes", payload) {
        Ok(_) => { stdout.println("invalid metadata retained"); match invalid.encode("safe") {
            Error(error) => stdout.println(error.to_string());
            Ok(_) => stdout.println("header injection accepted");
        } }
        Error(error) => stdout.println(error.to_string());
    }
    mut bad_boundary = HTTPMultipartBuilder.create();
    match bad_boundary.encode("bad\r\nvalue") {
        Error(error) => stdout.println(error.to_string());
        Ok(_) => stdout.println("invalid boundary accepted");
    }
    mut bad_content_type = HTTPMultipartBuilder.create();
    _ = bad_content_type.add("field", payload, null, "not a media type");
    match bad_content_type.encode("safe") {
        Error(error) => stdout.println(error.to_string());
        Ok(_) => stdout.println("invalid content type accepted");
    }
    mut collision = HTTPMultipartBuilder.create();
    mut collision_body: Array<Byte> = [112 as Byte, 114 as Byte, 101 as Byte, 102 as Byte,
        105 as Byte, 120 as Byte, 13 as Byte, 10 as Byte, 45 as Byte, 45 as Byte,
        122 as Byte, 105 as Byte, 114 as Byte, 107 as Byte, 45 as Byte, 98 as Byte,
        111 as Byte, 117 as Byte, 110 as Byte, 100 as Byte, 97 as Byte, 114 as Byte,
        121 as Byte, 13 as Byte, 10 as Byte, 115 as Byte, 117 as Byte, 102 as Byte,
        102 as Byte, 105 as Byte, 120 as Byte];
    match collision.add("field", collision_body) {
        Error(error) => stdout.println(error.to_string());
        Ok(_) => match collision.encode("zirk-boundary") {
            Error(error) => stdout.println(error.to_string());
            Ok(_) => stdout.println("boundary collision accepted");
        }
    }
    match URL.parse("http://127.0.0.1:1/upload") {
        Error(_) => stdout.println("invalid URL");
        Ok(url) => match HTTP.post_multipart(url, builder, "zirk-boundary") {
            Error(error) => stdout.println(error.to_string());
            Ok(response) => stdout.println(response.status_code());
        }
    }
    mut many = HTTPMultipartBuilder.create();
    mut index: Int32 = 0;
    while index < 256 {
        match many.add("field", [1 as Byte]) {
            Ok(_) => { }
            Error(error) => { stdout.println(error.to_string()); return; }
        }
        index += 1;
    }
    match many.add("overflow", [1 as Byte]) {
        Error(error) => stdout.println(error.to_string());
        Ok(_) => stdout.println("part limit missing");
    }
}"#
    .replace("EXPECTED_BYTES", &expected_bytes);
    std::fs::write(&source, program).unwrap();

    let output = zirk("run", &source, "http_multipart_builder_run", &[]);
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "added\n154\n45\n10\nwire exact\ninvalid metadata retained\nProtocol\nProtocol\nProtocol\nProtocol\nPermissionDenied\nTooManyParts\n"
    );
}

#[test]
fn bundled_std_http_authenticated_proxy_uses_environment_secret_only_for_proxy() {
    use std::io::{BufRead, BufReader, Write};

    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let byte_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let proxy_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_address = proxy_listener.local_addr().unwrap();
    let proxy = std::thread::spawn(move || {
        let (stream, _) = proxy_listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        assert_eq!(request_line, "GET http://127.0.0.1:1/path HTTP/1.1\r\n");
        let mut saw_auth = false;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':')
                && name.eq_ignore_ascii_case("proxy-authorization")
            {
                saw_auth = value.trim() == "Basic dXNlcjpzZWNyZXQ=";
            }
        }
        assert!(saw_auth, "proxy authorization was not sent to the proxy");
        reader
            .into_inner()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nproxy!")
            .unwrap();
    });

    let project = workspace("std_http_authenticated_proxy");
    let home = workspace("std_http_authenticated_proxy_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.proxy.auth.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nenvironment {{\nsecrets: {{ names: [\"PROXY_AUTH\"]; during: runtime; }}\n}}\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:1\", \"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            proxy_address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ Env }} from std.environment;
import {{ HTTPClient, HTTPProxy, HTTPMethod, HTTPHeaders, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match URL.parse("http://127.0.0.1:{}") {{
        Error(_) => stdout.println("proxy URL invalid");
        Ok(proxy_url) => match Env.get_secret("PROXY_AUTH") {{
            Error(_) => stdout.println("proxy secret denied");
            Ok(secret) => match HTTPProxy.create_authenticated(proxy_url, secret) {{
                Error(_) => stdout.println("proxy configuration rejected");
                Ok(proxy) => {{
                    mut certificate: Array<Byte> = [{certificate}];
                    mut roots: Array<Array<Byte>> = [certificate];
                    match HTTPClient.create_with_proxy_and_trust_roots(proxy, roots, 2) {{
                    Error(error) => stdout.println(error.to_string());
                    Ok(client) => match URL.parse("http://127.0.0.1:1/path") {{
                        Error(_) => stdout.println("destination URL invalid");
                        Ok(url) => {{
                            mut empty: Array<Byte> = [];
                            match client.request(HTTPMethod.Get, url, empty, HTTPHeaders.create()) {{
                                Error(error) => stdout.println(error.to_string());
                                Ok(response) => stdout.println(response.status_code());
                            }}
                            _ = client.close();
                            stdout.println("client closed");
                        }}
                    }}
                    }}
                }}
            }}
        }}
    }}
}}"#,
            proxy_address.port(),
            certificate = byte_literal(certificate)
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);
    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("PROXY_AUTH", "user:secret")
        .output()
        .expect("run authenticated HTTP proxy fixture");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "200\nclient closed\n"
    );
    proxy.join().unwrap();
}

#[test]
fn writing_through_an_object_view_leaves_the_sent_secret_unchanged() {
    use std::io::{BufRead, BufReader, Write};

    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let byte_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let proxy_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_address = proxy_listener.local_addr().unwrap();
    let proxy = std::thread::spawn(move || {
        for _ in 0..2 {
            let (stream, _) = proxy_listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            assert_eq!(request_line, "GET http://127.0.0.1:1/path HTTP/1.1\r\n");
            let mut saw_auth = false;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("proxy-authorization")
                {
                    saw_auth = value.trim() == "Basic dXNlcjpzZWNyZXQ=";
                }
            }
            assert!(saw_auth, "proxy authorization was not sent to the proxy");
            reader
                .into_inner()
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nproxy!",
                )
                .unwrap();
        }
    });

    let project = workspace("secret_object_write");
    let home = workspace("secret_object_write_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.proxy.auth.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nconnect: {{ origins: [\"http://127.0.0.1:1\", \"http://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            proxy_address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ SecretString }} from std.environment;
import {{ HTTPClient, HTTPProxy, HTTPMethod, HTTPHeaders, URL }} from std.http;
import {{ JSON }} from std.json;
import {{ stdout }} from std.io;
class Token extends SecretString {{ construct(value: String) {{ super(value); }} }}

fn overwrite(secret: SecretString): Void {{
    mut open: Object = secret;
    try {{
        open.__secret_payload = "written";
        stdout.println("wrote");
    }} catch RuntimeError(_) {{
        stdout.println("rejected");
    }}
    try {{
        inmut read: String = open.__secret_payload as String;
        stdout.println(read);
    }} catch RuntimeError(_) {{
        stdout.println("absent");
    }}
    stdout.println(secret);
    try {{
        stdout.println(JSON.stringify(secret));
    }} catch JsonConversionError(_) {{
        stdout.println("unrepresentable");
    }}
}}
fn send(secret: SecretString): Void {{
    overwrite(secret);
    match URL.parse("http://127.0.0.1:{}") {{
        Error(_) => stdout.println("proxy URL invalid");
        Ok(proxy_url) => match HTTPProxy.create_authenticated(proxy_url, secret) {{
            Error(_) => stdout.println("proxy configuration rejected");
            Ok(proxy) => {{
                mut certificate: Array<Byte> = [{certificate}];
                mut roots: Array<Array<Byte>> = [certificate];
                match HTTPClient.create_with_proxy_and_trust_roots(proxy, roots, 2) {{
                    Error(error) => stdout.println(error.to_string());
                    Ok(client) => match URL.parse("http://127.0.0.1:1/path") {{
                        Error(_) => stdout.println("destination URL invalid");
                        Ok(url) => {{
                            mut empty: Array<Byte> = [];
                            match client.request(HTTPMethod.Get, url, empty, HTTPHeaders.create()) {{
                                Error(error) => stdout.println(error.to_string());
                                Ok(response) => stdout.println(response.status_code());
                            }}
                            _ = client.close();
                            stdout.println("client closed");
                        }}
                    }}
                }}
            }}
        }}
    }}
}}
fn main(): Void {{
    send(SecretString("user:secret"));
    send(Token("user:secret"));
}}
main();"#,
            proxy_address.port(),
            certificate = byte_literal(certificate)
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);
    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run the object write fixture");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "wrote\nwritten\n<redacted>\n\"<redacted>\"\n200\nclient closed\nwrote\nwritten\n<redacted>\n\"<redacted>\"\n200\nclient closed\n"
    );
    proxy.join().unwrap();
}

#[test]
fn bundled_std_http_authenticated_https_proxy_uses_custom_trust_root() {
    use std::io::{BufRead, BufReader, Write};

    let cert = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
    let server_config = std::sync::Arc::new(
        tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                    cert.to_vec(),
                )],
                tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(key.to_vec()).unwrap(),
            )
            .unwrap(),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let config = std::sync::Arc::clone(&server_config);
    let proxy = std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let tls = tokio_rustls::rustls::StreamOwned::new(
            tokio_rustls::rustls::ServerConnection::new(config).unwrap(),
            socket,
        );
        let mut reader = BufReader::new(tls);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        assert_eq!(
            request_line,
            "GET http://example.invalid/resource HTTP/1.1\r\n"
        );
        let mut saw_auth = false;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':')
                && name.eq_ignore_ascii_case("proxy-authorization")
            {
                saw_auth = value.trim() == "Basic dXNlcjpzZWNyZXQ=";
            }
        }
        assert!(saw_auth);
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK")
            .unwrap();
    });

    let project = workspace("std_http_authenticated_https_proxy");
    let home = workspace("std_http_authenticated_https_proxy_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.proxy.https.auth\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nenvironment {{\nsecrets: {{ names: [\"PROXY_AUTH\"]; during: runtime; }}\n}}\nnetwork {{\nconnect: {{ origins: [\"http://example.invalid:80\", \"https://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            address.port()
        ),
    )
    .unwrap();
    let root_literal = root
        .iter()
        .map(|byte| format!("{byte} as Byte"))
        .collect::<Vec<_>>()
        .join(", ");
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ Env }} from std.environment;
import {{ HTTPClient, HTTPProxy, HTTPMethod, HTTPHeaders, URL }} from std.http;
import {{ stdout }} from std.io;
fn main(): Void {{
    match URL.parse("https://127.0.0.1:{proxy_port}") {{
        Error(_) => stdout.println("bad proxy URL");
        Ok(proxy_url) => match Env.get_secret("PROXY_AUTH") {{
            Error(_) => stdout.println("secret denied");
            Ok(secret) => match HTTPProxy.create_authenticated(proxy_url, secret) {{
                Error(_) => stdout.println("bad proxy config");
                Ok(proxy) => {{
                    mut roots: Array<Array<Byte>> = [[{root}]];
                    match HTTPClient.create_with_proxy_and_trust_roots(proxy, roots, 2) {{
                        Error(error) => stdout.println("create: " + error.to_string());
                        Ok(client) => match URL.parse("http://example.invalid:80/resource") {{
                            Error(_) => stdout.println("bad destination URL");
                            Ok(url) => {{
                                mut body: Array<Byte> = [];
                                match client.request(HTTPMethod.Get, url, body, HTTPHeaders.create()) {{
                                    Error(error) => stdout.println("request: " + error.to_string());
                                    Ok(response) => stdout.println(response.status_code());
                                }}
                                _ = client.close();
                                stdout.println("client closed");
                            }}
                        }}
                    }}
                }}
            }}
        }}
    }}
}}"#,
            proxy_port = address.port(),
            root = root_literal,
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);
    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("PROXY_AUTH", "user:secret")
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "200\nclient closed\n"
    );
    proxy.join().unwrap();
}

#[test]
fn bundled_http_client_uses_authenticated_proxy_for_custom_root_tunnel() {
    use std::io::{BufRead, BufReader, Write};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let destination_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let destination_address = destination_listener.local_addr().unwrap();
    let proxy_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_address = proxy_listener.local_addr().unwrap();

    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
    let server_config = std::sync::Arc::new(
        tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                    certificate.to_vec(),
                )],
                tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(private_key.to_vec())
                    .unwrap(),
            )
            .unwrap(),
    );
    let proxy_server_config = std::sync::Arc::new(
        tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                    certificate.to_vec(),
                )],
                tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(private_key.to_vec())
                    .unwrap(),
            )
            .unwrap(),
    );
    let destination = std::thread::spawn(move || {
        let (socket, _) = destination_listener.accept().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let tls = tokio_rustls::rustls::StreamOwned::new(
            tokio_rustls::rustls::ServerConnection::new(server_config).unwrap(),
            socket,
        );
        let mut reader = BufReader::new(tls);
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        assert_eq!(request, "GET /through-tunnel HTTP/1.1\r\n");
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" || header.is_empty() {
                break;
            }
            assert!(
                !header
                    .to_ascii_lowercase()
                    .starts_with("proxy-authorization:")
            );
        }
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\ntunneled")
            .unwrap();
        reader.get_mut().flush().unwrap();
    });

    proxy_listener.set_nonblocking(true).unwrap();
    let proxy = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(proxy_listener).unwrap();
            let (socket, _) = tokio::time::timeout(STARTUP_TIMEOUT, listener.accept())
                .await
                .unwrap()
                .unwrap();
            let acceptor = tokio_rustls::TlsAcceptor::from(proxy_server_config);
            let tls =
                tokio::time::timeout(std::time::Duration::from_secs(10), acceptor.accept(socket))
                    .await
                    .unwrap()
                    .unwrap();
            let mut reader = tokio::io::BufReader::new(tls);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).await.unwrap();
            assert_eq!(
                request_line,
                format!(
                    "CONNECT 127.0.0.1:{} HTTP/1.1\r\n",
                    destination_address.port()
                )
            );
            let mut saw_proxy_auth = false;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).await.unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
                assert!(!header.to_ascii_lowercase().starts_with("authorization:"));
                if header
                    .to_ascii_lowercase()
                    .starts_with("proxy-authorization:")
                {
                    assert_eq!(header.trim(), "Proxy-Authorization: Basic dXNlcjpzZWNyZXQ=");
                    saw_proxy_auth = true;
                }
            }
            assert!(saw_proxy_auth, "CONNECT credentials were not sent to proxy");
            let mut upstream = tokio::net::TcpStream::connect(destination_address)
                .await
                .unwrap();
            let mut tls = reader.into_inner();
            tls.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
            tokio::io::copy_bidirectional(&mut tls, &mut upstream)
                .await
                .unwrap();
        });
    });

    let byte_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let project = workspace("http_client_proxy_custom_roots");
    let home = workspace("http_client_proxy_custom_roots_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"http.proxy.custom.roots\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nenvironment {{\nsecrets: {{ names: [\"PROXY_AUTH\"]; during: runtime; }}\n}}\nnetwork {{\nconnect: {{ origins: [\"https://127.0.0.1:{}\", \"https://127.0.0.1:{}\"]; during: runtime; }}\n}}\n}}\n",
            destination_address.port(),
            proxy_address.port()
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            r#"import {{ Env }} from std.environment;
import {{ HTTPClient, HTTPClientOptions, HTTPHeaders, HTTPMethod, HTTPProxy, URL }} from std.http;
import {{ stdout }} from std.io;
fn close_probe(client: HTTPClient): Void {{ _ = client.close(); }}
fn request_through_proxy(proxy: HTTPProxy, roots: Array<Array<Byte>>, destination_port: UInt16): Void {{
    match HTTPClientOptions.create(
        connect_timeout_ms: 5000,
        response_headers_timeout_ms: 10000,
        response_idle_timeout_ms: 15000,
        max_origins: 2,
    ) {{
        Error(_) => stdout.println("client options invalid");
        Ok(options) => {{
            match HTTPClient.create_with_options_and_trust_roots(options, roots) {{
                Error(_) => stdout.println("custom-root options creation failed");
                Ok(client) => close_probe(client);
            }}
            match HTTPClient.create_with_options_and_proxy(options, proxy) {{
                Error(_) => stdout.println("proxy options creation failed");
                Ok(client) => close_probe(client);
            }}
            match HTTPClient.create_with_options_and_proxy_and_trust_roots(options, proxy, roots) {{
                Error(_) => stdout.println("client creation failed");
                Ok(client) => match URL.parse("https://127.0.0.1:" + destination_port.to_string() + "/through-tunnel") {{
                    Error(_) => stdout.println("destination URL invalid");
                    Ok(url) => {{
                        mut empty: Array<Byte> = [];
                        match client.request(HTTPMethod.Get, url, empty, HTTPHeaders.create()) {{
                            Error(error) => stdout.println(error.to_string());
                            Ok(response) => stdout.println(response.status_code());
                        }}
                        _ = client.close();
                        stdout.println("client closed");
                    }}
                }}
            }}
        }}
    }}
}}
fn main(): Void {{
    mut roots: Array<Array<Byte>> = [[{root}]];
    match URL.parse("https://127.0.0.1:{proxy_port}") {{
        Error(_) => stdout.println("proxy URL invalid");
        Ok(proxy_url) => match Env.get_secret("PROXY_AUTH") {{
            Error(_) => stdout.println("proxy credential denied");
            Ok(secret) => match HTTPProxy.create_authenticated(proxy_url, secret) {{
                Error(_) => stdout.println("proxy config invalid");
                Ok(proxy) => request_through_proxy(proxy, roots, {destination_port} as UInt16);
            }}
        }}
    }}
}}"#,
            root = byte_literal(root),
            proxy_port = proxy_address.port(),
            destination_port = destination_address.port(),
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);
    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("PROXY_AUTH", "user:secret")
        .output()
        .expect("run HTTPS client through explicit proxy");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "200\nclient closed\n"
    );
    proxy.join().unwrap();
    destination.join().unwrap();
}

#[test]
fn bundled_std_net_interfaces_returns_an_approved_typed_snapshot() {
    let project = workspace("approved_std_net_interfaces");
    let home = workspace("approved_std_net_interfaces_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project \"std.net.interfaces.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {\nnetwork {\ninspect_interfaces: { enabled: true; during: runtime; }\n}\n}\n",
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        "import { NetworkInterfaces } from std.net::interfaces;\n\
         import { stdout } from std.io;\n\
         fn main(): Void {\n\
             match NetworkInterfaces.snapshot() {\n\
                 Ok(addresses) => {\n\
                     stdout.println(addresses.length.to_string());\n\
                     mut saw_loopback: Boolean = false;\n\
                     for address in addresses {\n\
                         if address.is_loopback { saw_loopback = true; }\n\
                         if address.prefix_length > 128 as UInt8 { stdout.println(\"invalid prefix\"); }\n\
                     }\n\
                     stdout.println(saw_loopback.to_string());\n\
                 }\n\
                 Error(error) => stdout.println(error.to_string());\n\
             }\n\
         }",
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved interface inspection program");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let output = normalize(&String::from_utf8_lossy(&run.stdout));
    let mut lines = output.lines();
    let count = lines
        .next()
        .expect("snapshot count")
        .parse::<usize>()
        .unwrap();
    assert!(count > 0 && count <= 256);
    assert_eq!(lines.next(), Some("true"));
    assert_eq!(lines.next(), None);
}

#[test]
fn bundled_std_net_interfaces_denies_snapshot_without_authority() {
    let project = workspace("denied_std_net_interfaces");
    let home = workspace("denied_std_net_interfaces_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.net.interfaces.denied.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { network.inspect_interfaces; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        "import { NetworkInterfaces } from std.net::interfaces;\n\
         import { stdout } from std.io;\n\
         fn main(): Void {\n\
             match NetworkInterfaces.snapshot() {\n\
                 Ok(_) => stdout.println(\"unexpected access\");\n\
                 Error(error) => stdout.println(error.to_string());\n\
             }\n\
         }",
    )
    .unwrap();

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run interface inspection without authority");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "PermissionDenied\n"
    );
}

#[cfg(unix)]
#[test]
fn bundled_std_net_local_streams_run_an_approved_unix_socket_exchange() {
    let project = workspace("approved_std_net_local");
    let home = workspace("approved_std_net_local_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let socket = std::env::temp_dir().join(format!("zl-{}.sock", std::process::id()));
    let endpoint = format!("unix://{}", socket.display());
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.net.local.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlocal_connect: {{ endpoints: [\"{endpoint}\"]; during: runtime; }}\nlocal_listen: {{ endpoints: [\"{endpoint}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ LocalListener, LocalReadResult, LocalStaleEndpointPolicy, LocalStream }} from std.net::local;\n\
             import {{ stdout }} from std.io;\n\
             fn main(): Void {{\n\
                 match LocalListener.bind(\"{endpoint}\", LocalStaleEndpointPolicy.RejectExisting) {{\n\
                     Ok(listener) => {{\n\
                         match LocalStream.connect(\"{endpoint}\") {{\n\
                             Ok(client) => {{\n\
                                 match listener.accept() {{\n\
                                     Ok(server) => {{\n\
                                         match client.write_all([112 as Byte, 105 as Byte, 110 as Byte, 103 as Byte]) {{\n\
                                             Ok(_) => {{\n\
                                                 match server.read(4 as UInt64) {{\n\
                                                     LocalReadResult.Value(bytes) => stdout.println(bytes.length.to_string());\n\
                                                     LocalReadResult.End => stdout.println(\"eof\");\n\
                                                     LocalReadResult.Error(error) => stdout.println(error.to_string());\n\
                                                 }}\n\
                                             }}\n\
                                             Error(error) => stdout.println(error.to_string());\n\
                                         }}\n\
                                         _ = client.close();\n\
                                         _ = server.close();\n\
                                     }}\n\
                                     Error(error) => stdout.println(error.to_string());\n\
                                 }}\n\
                             }}\n\
                             Error(error) => stdout.println(error.to_string());\n\
                         }}\n\
                         _ = listener.close();\n\
                     }}\n\
                     Error(error) => stdout.println(error.to_string());\n\
                 }}\n\
             }}"
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved local socket program");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(normalize(&String::from_utf8_lossy(&run.stdout)), "4\n");
    assert!(
        !socket.exists(),
        "listener cleanup removes its owned socket"
    );
}

#[cfg(windows)]
#[test]
fn bundled_std_net_local_streams_run_an_approved_named_pipe_exchange() {
    let project = workspace("approved_std_net_local_named_pipe");
    let home = workspace("approved_std_net_local_named_pipe_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let endpoint = format!("npipe://./pipe/zirk-local-e2e-{}", std::process::id());
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.net.local.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlocal_connect: {{ endpoints: [\"{endpoint}\"]; during: runtime; }}\nlocal_listen: {{ endpoints: [\"{endpoint}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ LocalListener, LocalReadResult, LocalStaleEndpointPolicy, LocalStream }} from std.net::local;\n\
             import {{ stdout }} from std.io;\n\
             fn main(): Void {{\n\
                 match LocalListener.bind(\"{endpoint}\", LocalStaleEndpointPolicy.RejectExisting) {{\n\
                     Ok(listener) => {{\n\
                         match LocalStream.connect(\"{endpoint}\") {{\n\
                             Ok(client) => {{\n\
                                 match listener.accept() {{\n\
                                     Ok(server) => {{\n\
                                         match client.write_all([112 as Byte, 105 as Byte, 110 as Byte, 103 as Byte]) {{\n\
                                             Ok(_) => {{\n\
                                                 match server.read(4 as UInt64) {{\n\
                                                     LocalReadResult.Value(bytes) => stdout.println(bytes.length.to_string());\n\
                                                     LocalReadResult.End => stdout.println(\"eof\");\n\
                                                     LocalReadResult.Error(error) => stdout.println(error.to_string());\n\
                                                 }}\n\
                                             }}\n\
                                             Error(error) => stdout.println(error.to_string());\n\
                                         }}\n\
                                         _ = client.close();\n\
                                         _ = server.close();\n\
                                     }}\n\
                                     Error(error) => stdout.println(error.to_string());\n\
                                 }}\n\
                             }}\n\
                             Error(error) => stdout.println(error.to_string());\n\
                         }}\n\
                         _ = listener.close();\n\
                     }}\n\
                     Error(error) => stdout.println(error.to_string());\n\
                 }}\n\
             }}"
        ),
    )
    .unwrap();

    seed_exact_test_consent(&project, &home);

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run approved named pipe program");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(normalize(&String::from_utf8_lossy(&run.stdout)), "4\n");
}

#[cfg(unix)]
#[test]
fn bundled_std_net_local_listener_denies_missing_authority_before_path_creation() {
    let project = workspace("denied_std_net_local");
    let home = workspace("denied_std_net_local_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let socket = std::env::temp_dir().join(format!("zd-{}.sock", std::process::id()));
    let endpoint = format!("unix://{}", socket.display());
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.net.local.denied.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { network.local.listen; }\n",
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"),
        format!(
            "import {{ LocalListener, LocalStaleEndpointPolicy }} from std.net::local;\n\
             import {{ stdout }} from std.io;\n\
             fn main(): Void {{\n\
                 match LocalListener.bind(\"{endpoint}\", LocalStaleEndpointPolicy.RejectExisting) {{\n\
                     Ok(listener) => {{ stdout.println(\"unexpectedly bound\"); _ = listener.close(); }}\n\
                     Error(error) => stdout.println(error.to_string());\n\
                 }}\n\
             }}"
        ),
    )
    .unwrap();

    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run local listener without listen authority");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "PermissionDenied\n"
    );
    assert!(
        !socket.exists(),
        "a denied bind must not create the endpoint path"
    );
}

#[test]
fn bundled_std_fs_runs_bounded_reads_writes_lines_chunks_append_and_metadata() {
    let project = workspace("std_fs_core_roundtrip");
    let home = workspace("std_fs_core_roundtrip_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let input = project.join("src/input.txt");
    let output = project.join("src/output.txt");
    std::fs::write(&input, b"alpha\r\n\r\nbeta\n").unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.roundtrip.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.read; filesystem.write; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { File, FileChunk, FileError, FileLine, OpenOptions } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match Path.of("src/input.txt").absolute() {
        Ok(path) => stdout.println(path.as_string());
        Error(_) => stdout.println("absolute-path-error");
    }
    match Path.of("src/input.txt").canonicalize() {
        Ok(path) => stdout.println(path.as_string());
        Error(_) => stdout.println("canonical-path-error");
    }
    match File.read_text(Path.of("src/input.txt"), 128) {
        Ok(text) => stdout.println(text);
        Error(_) => stdout.println("text-read-error");
    }
    match File.read_bytes(Path.of("src/input.txt"), 128) {
        Ok(bytes) => stdout.println(bytes.length);
        Error(_) => stdout.println("byte-read-error");
    }
    match File.write_text(Path.of("src/output.txt"), "created") {
        Ok(_) => stdout.println("write-ok");
        Error(_) => stdout.println("write-error");
    }
    match File.append_text(Path.of("src/output.txt"), "-tail") {
        Ok(_) => stdout.println("append-ok");
        Error(_) => stdout.println("append-error");
    }
    match File.read_text(Path.of("src/output.txt"), 128) {
        Ok(text) => stdout.println(text);
        Error(_) => stdout.println("output-read-error");
    }
    match File.open(Path.of("src/input.txt"), OpenOptions.read_only()) with file {
        Ok(file) => {
            for line in file.lines() {
                match line {
                    FileLine.Line(text) => stdout.println(text);
                    FileLine.Error(_) => stdout.println("line-error");
                    _ => {}
                }
            }
            match file.metadata() {
                Ok(metadata) => stdout.println(metadata.size());
                Error(_) => stdout.println("handle-metadata-error");
            }
        }
        Error(_) => stdout.println("open-error");
    }
    match File.open(Path.of("src/input.txt"), OpenOptions.read_only()) with file {
        Ok(file) => {
            match file.read_exact(5) {
                Ok(bytes) => stdout.println(bytes.length);
                Error(_) => stdout.println("exact-read-error");
            }
            match file.read_exact(20) {
                Error(error) => match error {
                    FileError.EndOfStream => stdout.println("short-read");
                    _ => stdout.println("short-read-wrong-error");
                };
                Ok(_) => stdout.println("short-read-succeeded");
            }
        }
        Error(_) => stdout.println("exact-open-error");
    }
    match File.open(Path.of("src/input.txt"), OpenOptions.read_only()) with file {
        Ok(file) => {
            match file.chunks(4) {
                Ok(chunks) => {
                    for chunk in chunks {
                        match chunk {
                            FileChunk.Data(bytes) => stdout.println(bytes.length);
                            FileChunk.Error(_) => stdout.println("chunk-error");
                        }
                    }
                }
                Error(_) => stdout.println("chunks-error");
            }
        }
        Error(_) => stdout.println("chunk-open-error");
    }
    match File.open(Path.of("src/input.txt"), OpenOptions.read_only()) with file {
        Ok(file) => {
            match file.chunks(4) {
                Ok(chunks) => {
                    _ = file.close();
                    for chunk in chunks {
                        match chunk {
                            FileChunk.Error(error) => match error {
                                FileError.Closed => stdout.println("closed-iterator");
                                _ => stdout.println("closed-iterator-wrong-error");
                            };
                            FileChunk.Data(_) => stdout.println("closed-iterator-read-data");
                        }
                    }
                }
                Error(_) => stdout.println("closed-chunks-error");
            }
        }
        Error(_) => stdout.println("closed-open-error");
    }
    match File.metadata_for(Path.of("src/output.txt")) {
        Ok(metadata) => stdout.println(metadata.size());
        Error(_) => stdout.println("path-metadata-error");
    }
    match File.exists(Path.of("src/output.txt")) {
        Ok(exists) => stdout.println(exists);
        Error(_) => stdout.println("exists-error");
    }
}
"#,
    )
    .unwrap();

    let absolute_input_scope = project
        .join("src")
        .join("input.txt")
        .to_string_lossy()
        .into_owned();
    let input_scope = input.canonicalize().unwrap().to_string_lossy().into_owned();
    let output_scope = project
        .canonicalize()
        .unwrap()
        .join("src/output.txt")
        .to_string_lossy()
        .into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
            // `Path.absolute()` authorizes the lexical absolute spelling;
            // file reads authorize the resolved canonical spelling. On
            // Windows these can differ because canonical paths use the
            // extended-length `\\?\` prefix.
            filesystem_read: [
                absolute_input_scope.clone(),
                input_scope.clone(),
                output_scope.clone(),
            ]
            .into(),
            filesystem_write: [output_scope].into(),
            ..Default::default()
        }),
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run filesystem roundtrip");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        format!(
            "{absolute_input_scope}\n{input_scope}\nalpha\n\nbeta\n\n14\nwrite-ok\nappend-ok\ncreated-tail\nalpha\n\nbeta\n14\n5\nshort-read\n4\n4\n4\n2\nclosed-iterator\n12\ntrue\n"
        ),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(std::fs::read_to_string(output).unwrap(), "created-tail");
}

#[test]
fn bundled_std_fs_directory_listing_uses_its_own_nonrecursive_scope() {
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_directory_scope");
    let home = workspace("std_fs_directory_scope_home");
    std::fs::create_dir_all(project.join("src/data")).unwrap();
    let entry = project.join("src/data/one.txt");
    std::fs::write(&entry, "item").unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.directory.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.read; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { Directory, DirectoryEntry, FileError } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match Directory.entries(Path.of("src/data")) with entries {
        Ok(entries) => {
            match entries.next_entry() {
                DirectoryEntry.Item(path, _) => stdout.println(path);
                _ => stdout.println("missing-entry");
            }
            _ = entries.close();
        }
        Error(error) => stdout.println(error.to_string());
    }
    match Directory.entries(Path.of("src/missing")) {
        Error(error) => match error {
            FileError.NotFound => stdout.println("missing");
            _ => stdout.println("missing-wrong-error");
        };
        Ok(_) => stdout.println("missing-was-found");
    }
    match Directory.entries(Path.of("src/data/one.txt")) {
        Error(error) => match error {
            FileError.WrongType => stdout.println("wrong-type");
            _ => stdout.println("wrong-type-wrong-error");
        };
        Ok(_) => stdout.println("file-was-a-directory");
    }
    match Directory.entries(Path.of("src/denied")) {
        Error(error) => match error {
            FileError.PermissionDenied => stdout.println("denied");
            _ => stdout.println("denied-wrong-error");
        };
        Ok(_) => stdout.println("denied-was-authorized");
    }
    match Directory.walk(Path.of("src/data"), 4 as UInt32, 100) {
        Ok(_) => stdout.println("walk-was-authorized");
        Error(error) => match error {
            FileError.PermissionDenied => stdout.println("walk-denied");
            _ => stdout.println(error.to_string());
        };
    }
}
"#,
    )
    .unwrap();

    let resource = project
        .canonicalize()
        .unwrap()
        .join("src/data")
        .to_string_lossy()
        .into_owned();
    let missing_resource = project
        .canonicalize()
        .unwrap()
        .join("src/missing")
        .to_string_lossy()
        .into_owned();
    let file_resource = entry.canonicalize().unwrap().to_string_lossy().into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [
                FilesystemOperationScope {
                    capability: "filesystem.read".into(),
                    operation: "directory.entries".into(),
                    requester: "local".into(),
                    resource: resource.clone(),
                    extent: FilesystemScopeExtent::Directory,
                },
                FilesystemOperationScope {
                    capability: "filesystem.read".into(),
                    operation: "directory.entries".into(),
                    requester: "local".into(),
                    resource: missing_resource,
                    extent: FilesystemScopeExtent::Directory,
                },
                FilesystemOperationScope {
                    capability: "filesystem.read".into(),
                    operation: "directory.entries".into(),
                    requester: "local".into(),
                    resource: file_resource,
                    extent: FilesystemScopeExtent::Directory,
                },
            ]
            .into(),
            ..PermissionScopes::default()
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run directory permission fixture");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        format!(
            "{}\nmissing\nwrong-type\ndenied\nwalk-denied\n",
            entry.canonicalize().unwrap().display()
        ),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[cfg(unix)]
#[test]
fn bundled_std_fs_walk_is_bounded_and_does_not_follow_symlinks() {
    use std::os::unix::fs::symlink;
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_walk_scope");
    let home = workspace("std_fs_walk_scope_home");
    let root = project.join("src/data");
    let nested = root.join("nested");
    let outside = project.join("outside");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(nested.join("inside.txt"), "inside").unwrap();
    std::fs::write(outside.join("secret.txt"), "outside").unwrap();
    symlink(&outside, root.join("external-link")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.walk.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.read; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { Directory, DirectoryEntry } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match Directory.walk(Path.of("src/data"), 8 as UInt32, 16) with walker {
        Ok(walker) => {
            for entry in walker {
                match entry {
                    DirectoryEntry.Item(path, _) => stdout.println(path);
                    DirectoryEntry.Error(_) => stdout.println("walk-error");
                    _ => {}
                }
            }
            _ = walker.close();
        }
        Error(_) => stdout.println("walk-open-error");
    }
}
"#,
    )
    .unwrap();

    let canonical_root = root.canonicalize().unwrap();
    let resource = canonical_root.to_string_lossy().into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [FilesystemOperationScope {
                capability: "filesystem.read".into(),
                operation: "directory.walk".into(),
                requester: "local".into(),
                resource,
                extent: FilesystemScopeExtent::Descendants,
            }]
            .into(),
            ..PermissionScopes::default()
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run bounded directory walker");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let mut paths = String::from_utf8_lossy(&run.stdout)
        .lines()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    paths.sort();
    assert_eq!(
        paths,
        [
            canonical_root
                .join("external-link")
                .to_string_lossy()
                .into_owned(),
            canonical_root.join("nested").to_string_lossy().into_owned(),
            canonical_root
                .join("nested/inside.txt")
                .to_string_lossy()
                .into_owned(),
        ]
        .into_iter()
        .collect::<Vec<_>>(),
        "the walk must report the symlink itself without traversing its target"
    );
}

#[test]
fn bundled_std_fs_create_all_and_recursive_size_enforce_scopes_and_bounds() {
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_create_size");
    let home = workspace("std_fs_create_size_home");
    let data = project.join("src/data");
    std::fs::create_dir_all(data.join("nested")).unwrap();
    std::fs::write(data.join("top.txt"), "12").unwrap();
    std::fs::write(data.join("nested/inside.txt"), "abc").unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.size.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.read; filesystem.write; filesystem.metadata; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { Directory, DirectoryEntry, FileError } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match Directory.create_all(Path.of("src/generated/deep")) {
        Ok(_) => stdout.println("created");
        Error(_) => stdout.println("create-error");
    }
    match Directory.size(Path.of("src/data"), 8 as UInt32, 16, 64) {
        Ok(size) => stdout.println(size);
        Error(_) => stdout.println("size-error");
    }
    match Directory.is_empty(Path.of("src/data")) {
        Ok(empty) => stdout.println(empty);
        Error(_) => stdout.println("data-empty-error");
    }
    match Directory.is_empty(Path.of("src/generated/deep")) {
        Ok(empty) => stdout.println(empty);
        Error(_) => stdout.println("generated-empty-error");
    }
    match Directory.size(Path.of("src/data"), 0 as UInt32, 16, 64) {
        Error(error) => match error {
            FileError.Limit => stdout.println("depth-limited");
            _ => stdout.println("depth-limit-wrong-error");
        };
        Ok(_) => stdout.println("depth-limit-missed");
    }
    match Directory.size(Path.of("src/data"), 8 as UInt32, 1, 64) {
        Error(error) => match error {
            FileError.Limit => stdout.println("entries-limited");
            _ => stdout.println("entry-limit-wrong-error");
        };
        Ok(_) => stdout.println("entry-limit-missed");
    }
    match Directory.size(Path.of("src/data"), 8 as UInt32, 16, 4) {
        Error(error) => match error {
            FileError.Limit => stdout.println("bytes-limited");
            _ => stdout.println("byte-limit-wrong-error");
        };
        Ok(_) => stdout.println("byte-limit-missed");
    }
    match Directory.walk(Path.of("src/data"), 8 as UInt32, 1) {
        Ok(walker) => {
            _ = walker.next_entry();
            match walker.next_entry() {
                DirectoryEntry.Error(error) => match error {
                    FileError.Limit => stdout.println("walk-entry-limited");
                    _ => stdout.println("walk-entry-wrong-error");
                };
                _ => stdout.println("walk-entry-limit-missed");
            }
            _ = walker.close();
        }
        Error(_) => stdout.println("walk-open-error");
    }
}
"#,
    )
    .unwrap();

    let source_scope = project
        .canonicalize()
        .unwrap()
        .join("src")
        .to_string_lossy()
        .into_owned();
    let data_scope = data.canonicalize().unwrap().to_string_lossy().into_owned();
    let generated_scope = project
        .canonicalize()
        .unwrap()
        .join("src/generated/deep")
        .to_string_lossy()
        .into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [
                FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: "directory.create_all".into(),
                    requester: "local".into(),
                    resource: source_scope,
                    extent: FilesystemScopeExtent::Descendants,
                },
                FilesystemOperationScope {
                    capability: "filesystem.metadata".into(),
                    operation: "directory.size".into(),
                    requester: "local".into(),
                    resource: data_scope.clone(),
                    extent: FilesystemScopeExtent::Descendants,
                },
                FilesystemOperationScope {
                    capability: "filesystem.read".into(),
                    operation: "directory.is_empty".into(),
                    requester: "local".into(),
                    resource: data_scope.clone(),
                    extent: FilesystemScopeExtent::Directory,
                },
                FilesystemOperationScope {
                    capability: "filesystem.read".into(),
                    operation: "directory.is_empty".into(),
                    requester: "local".into(),
                    resource: generated_scope,
                    extent: FilesystemScopeExtent::Directory,
                },
                FilesystemOperationScope {
                    capability: "filesystem.read".into(),
                    operation: "directory.walk".into(),
                    requester: "local".into(),
                    resource: data_scope.clone(),
                    extent: FilesystemScopeExtent::Descendants,
                },
            ]
            .into(),
            ..PermissionScopes::default()
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run bounded directory operations");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "created\n5\nfalse\ntrue\ndepth-limited\nentries-limited\nbytes-limited\nwalk-entry-limited\n"
    );
    assert!(project.join("src/generated/deep").is_dir());
}

#[cfg(unix)]
#[test]
fn bundled_std_fs_recursive_removal_requires_bounds_and_does_not_follow_links() {
    use std::os::unix::fs::symlink;
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_remove_scope");
    let home = workspace("std_fs_remove_scope_home");
    let root = project.join("src/data");
    let keep = project.join("src/keep");
    let outside = project.join("outside");
    std::fs::create_dir_all(root.join("nested")).unwrap();
    std::fs::create_dir_all(&keep).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(root.join("remove.txt"), "remove").unwrap();
    std::fs::write(root.join("nested/inside.txt"), "remove").unwrap();
    std::fs::write(keep.join("keep.txt"), "keep").unwrap();
    std::fs::write(outside.join("secret.txt"), "keep outside").unwrap();
    symlink(&outside, root.join("external-link")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.remove.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.write; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { Directory, FileError } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match Directory.remove(Path.of("src/data/remove.txt")) {
        Ok(_) => stdout.println("file-removed");
        Error(_) => stdout.println("file-remove-error");
    }
    match Directory.remove_all(Path.of("src/keep"), 8 as UInt32, 0) {
        Error(error) => match error {
            FileError.Limit => stdout.println("zero-bound-rejected");
            _ => stdout.println("zero-bound-wrong-error");
        };
        Ok(_) => stdout.println("zero-bound-accepted");
    }
    match Directory.remove_all(Path.of("src/data"), 8 as UInt32, 16) {
        Ok(_) => stdout.println("tree-removed");
        Error(_) => stdout.println("tree-remove-error");
    }
}
"#,
    )
    .unwrap();

    let file_scope = root
        .canonicalize()
        .unwrap()
        .join("remove.txt")
        .to_string_lossy()
        .into_owned();
    let tree_scope = root.canonicalize().unwrap().to_string_lossy().into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [
                FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: "directory.remove".into(),
                    requester: "local".into(),
                    resource: file_scope,
                    extent: FilesystemScopeExtent::Exact,
                },
                FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: "directory.remove_all".into(),
                    requester: "local".into(),
                    resource: tree_scope,
                    extent: FilesystemScopeExtent::Descendants,
                },
            ]
            .into(),
            ..PermissionScopes::default()
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run bounded recursive removal");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "file-removed\nzero-bound-rejected\ntree-removed\n"
    );
    assert!(!root.exists());
    assert_eq!(
        std::fs::read_to_string(keep.join("keep.txt")).unwrap(),
        "keep"
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "keep outside"
    );
}

#[test]
fn bundled_std_fs_copy_checks_source_and_destination_scopes_separately() {
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_copy_scopes");
    let home = workspace("std_fs_copy_scopes_home");
    let source = project.join("src/source");
    std::fs::create_dir_all(source.join("nested")).unwrap();
    std::fs::write(source.join("nested/item.txt"), "copied-data").unwrap();
    std::fs::create_dir_all(project.join("src/replaced/old")).unwrap();
    std::fs::write(project.join("src/replaced/old/item.txt"), "old-data").unwrap();
    std::fs::write(project.join("src/private.txt"), "private-data").unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.copy.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.read; filesystem.write; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { Directory, FileError } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match Directory.copy(Path.of("src/source"), Path.of("src/copied"), false, 8 as UInt32, 16) {
        Ok(_) => stdout.println("copied");
        Error(error) => stdout.println(error.to_string());
    }
    match Directory.copy(Path.of("src/source"), Path.of("src/copied"), false, 8 as UInt32, 16) {
        Error(error) => match error {
            FileError.AlreadyExists => stdout.println("replace-required");
            _ => stdout.println("existing-wrong-error");
        };
        Ok(_) => stdout.println("existing-overwritten");
    }
    match Directory.copy(Path.of("src/source"), Path.of("src/replaced"), true, 8 as UInt32, 16) {
        Ok(_) => stdout.println("replaced");
        Error(error) => stdout.println("replace-error:" + error.to_string());
    }
    match Directory.copy(Path.of("src/source"), Path.of("src/denied"), false, 8 as UInt32, 16) {
        Error(error) => match error {
            FileError.PermissionDenied => stdout.println("destination-denied");
            _ => stdout.println("destination-wrong-error");
        };
        Ok(_) => stdout.println("destination-was-authorized");
    }
    match Directory.copy(Path.of("src/private.txt"), Path.of("src/other"), false, 8 as UInt32, 16) {
        Error(error) => match error {
            FileError.PermissionDenied => stdout.println("source-denied");
            _ => stdout.println("source-wrong-error");
        };
        Ok(_) => stdout.println("source-was-authorized");
    }
}
"#,
    )
    .unwrap();

    let canonical_project = project.canonicalize().unwrap();
    let source_scope = canonical_project
        .join("src/source")
        .to_string_lossy()
        .into_owned();
    let copied_scope = canonical_project
        .join("src/copied")
        .to_string_lossy()
        .into_owned();
    let replaced_scope = canonical_project
        .join("src/replaced")
        .to_string_lossy()
        .into_owned();
    let other_scope = canonical_project
        .join("src/other")
        .to_string_lossy()
        .into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [
                FilesystemOperationScope {
                    capability: "filesystem.read".into(),
                    operation: "directory.copy.source".into(),
                    requester: "local".into(),
                    resource: source_scope,
                    extent: FilesystemScopeExtent::Descendants,
                },
                FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: "directory.copy.destination".into(),
                    requester: "local".into(),
                    resource: copied_scope,
                    extent: FilesystemScopeExtent::Descendants,
                },
                FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: "directory.copy.destination".into(),
                    requester: "local".into(),
                    resource: other_scope,
                    extent: FilesystemScopeExtent::Descendants,
                },
                FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: "directory.copy.destination".into(),
                    requester: "local".into(),
                    resource: replaced_scope.clone(),
                    extent: FilesystemScopeExtent::Descendants,
                },
                FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: "directory.copy.replace".into(),
                    requester: "local".into(),
                    resource: replaced_scope,
                    extent: FilesystemScopeExtent::Descendants,
                },
            ]
            .into(),
            ..PermissionScopes::default()
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run bounded directory copy");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "copied\nreplace-required\nreplaced\ndestination-denied\nsource-denied\n",
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(project.join("src/copied/nested/item.txt")).unwrap(),
        "copied-data"
    );
    assert!(!project.join("src/replaced/old").exists());
    assert_eq!(
        std::fs::read_to_string(project.join("src/replaced/nested/item.txt")).unwrap(),
        "copied-data"
    );
    assert!(!project.join("src/denied").exists());
    assert!(!project.join("src/other").exists());
}

#[cfg(unix)]
#[test]
fn bundled_std_fs_recursive_size_and_copy_report_links_without_following_them() {
    use std::os::unix::fs::symlink;
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_copy_symlink");
    let home = workspace("std_fs_copy_symlink_home");
    let source = project.join("src/source");
    let outside = project.join("outside");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let target = outside.join("large-target.txt");
    std::fs::write(&target, vec![b'x'; 256]).unwrap();
    let link = source.join("external-link");
    symlink(&target, &link).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.copy.symlink.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.read; filesystem.write; filesystem.metadata; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { Directory, FileError } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match Directory.size(Path.of("src/source"), 8 as UInt32, 16, 1024) {
        Ok(size) => stdout.println(size);
        Error(_) => stdout.println("size-error");
    }
    match Directory.copy(Path.of("src/source"), Path.of("src/copied"), false, 8 as UInt32, 16) {
        Error(error) => match error {
            FileError.Unsupported => stdout.println("link-copy-unsupported");
            _ => stdout.println("copy-wrong-error");
        };
        Ok(_) => stdout.println("link-was-copied");
    }
}
"#,
    )
    .unwrap();

    let canonical_project = project.canonicalize().unwrap();
    let source_scope = source
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let copied_scope = canonical_project
        .join("src/copied")
        .to_string_lossy()
        .into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [
                FilesystemOperationScope {
                    capability: "filesystem.metadata".into(),
                    operation: "directory.size".into(),
                    requester: "local".into(),
                    resource: source_scope.clone(),
                    extent: FilesystemScopeExtent::Descendants,
                },
                FilesystemOperationScope {
                    capability: "filesystem.read".into(),
                    operation: "directory.copy.source".into(),
                    requester: "local".into(),
                    resource: source_scope,
                    extent: FilesystemScopeExtent::Descendants,
                },
                FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: "directory.copy.destination".into(),
                    requester: "local".into(),
                    resource: copied_scope,
                    extent: FilesystemScopeExtent::Descendants,
                },
            ]
            .into(),
            ..PermissionScopes::default()
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run link-safe size and copy");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let symlink_size = std::fs::symlink_metadata(&link).unwrap().len();
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        format!("{symlink_size}\nlink-copy-unsupported\n"),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(std::fs::read(&target).unwrap(), vec![b'x'; 256]);
    // A copy that fails leaves nothing behind.
    assert!(!project.join("src/copied").exists());
    assert_eq!(std::fs::read_dir(project.join("src")).unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn bundled_std_fs_links_inspect_targets_without_opening_them_and_scope_creation() {
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_link_api");
    let home = workspace("std_fs_link_api_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(project.join("outside")).unwrap();
    let target = project.join("outside/secret.txt");
    std::fs::write(&target, "do not read through the link").unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.link.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.metadata; filesystem.write; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { FileError, Link, LinkKind } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match Link.create(Path.of("../outside/secret.txt"), Path.of("src/link"), LinkKind.File) {
        Ok(_) => {}
        Error(_) => stdout.println("create-error");
    }
    match Link.is_link(Path.of("src/link")) {
        Ok(value) => stdout.println(value);
        Error(_) => stdout.println("inspect-error");
    }
    match Link.read_target(Path.of("src/link")) {
        Ok(path) => stdout.println(path.as_string());
        Error(_) => stdout.println("target-error");
    }
    match Link.create(Path.of("../outside/secret.txt"), Path.of("src/denied-link"), LinkKind.File) {
        Error(error) => match error {
            FileError.PermissionDenied => stdout.println("denied");
            _ => stdout.println("denied-wrong-error");
        };
        Ok(_) => stdout.println("denied-create-succeeded");
    }
}
"#,
    )
    .unwrap();

    let canonical_project = project.canonicalize().unwrap();
    let link_scope = canonical_project
        .join("src/link")
        .to_string_lossy()
        .into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [
                FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: "link.create.destination".into(),
                    requester: "local".into(),
                    resource: link_scope.clone(),
                    extent: FilesystemScopeExtent::Exact,
                },
                FilesystemOperationScope {
                    capability: "filesystem.metadata".into(),
                    operation: "link.is_link".into(),
                    requester: "local".into(),
                    resource: link_scope.clone(),
                    extent: FilesystemScopeExtent::Exact,
                },
                FilesystemOperationScope {
                    capability: "filesystem.metadata".into(),
                    operation: "link.read_target".into(),
                    requester: "local".into(),
                    resource: link_scope,
                    extent: FilesystemScopeExtent::Exact,
                },
            ]
            .into(),
            ..PermissionScopes::default()
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run symbolic link operations");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "true\n../outside/secret.txt\ndenied\n",
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "do not read through the link"
    );
    assert!(
        std::fs::symlink_metadata(project.join("src/link"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!project.join("src/denied-link").exists());
}

#[test]
fn bundled_std_fs_temporary_resources_are_unique_scoped_and_owned() {
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_temporary");
    let home = workspace("std_fs_temporary_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.temporary.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.write; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { FileError, Temporary } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match Temporary.file(Path.of("src")) {
        Ok(temp) => {
            match temp.path() {
                Ok(path) => stdout.println(path.as_string());
                Error(_) => stdout.println("file-path-error");
            }
            match temp.close() {
                Ok(_) => stdout.println("file-closed");
                Error(_) => stdout.println("file-cleanup-error");
            }
        }
        Error(error) => match error {
            FileError.Unsupported => stdout.println("file-unsupported");
            _ => stdout.println("file-create-error");
        };
    }
    match Temporary.file(Path.of("src")) {
        Ok(temp) => {
            match temp.path() {
                Ok(path) => stdout.println(path.as_string());
                Error(_) => stdout.println("second-file-path-error");
            }
            match temp.close() {
                Ok(_) => stdout.println("file-closed");
                Error(_) => stdout.println("second-file-cleanup-error");
            }
        }
        Error(error) => match error {
            FileError.Unsupported => stdout.println("second-file-unsupported");
            _ => stdout.println("second-file-create-error");
        };
    }
    match Temporary.directory(Path.of("src")) {
        Ok(temp) => {
            match temp.path() {
                Ok(path) => stdout.println(path.as_string());
                Error(_) => stdout.println("directory-path-error");
            }
            match temp.close() {
                Ok(_) => stdout.println("directory-closed");
                Error(_) => stdout.println("directory-cleanup-error");
            }
        }
        Error(error) => match error {
            FileError.Unsupported => stdout.println("directory-unsupported");
            _ => stdout.println("directory-create-error");
        };
    }
    match Temporary.file(Path.of("src")) {
        Ok(temp) => {
            match temp.path() {
                Ok(path) => stdout.println(path.as_string());
                Error(_) => stdout.println("released-file-path-error");
            }
            match temp.release() {
                Ok(_) => stdout.println("released");
                Error(_) => stdout.println("release-error");
            }
        }
        Error(error) => match error {
            FileError.Unsupported => stdout.println("released-file-unsupported");
            _ => stdout.println("released-file-create-error");
        };
    }
}
"#,
    )
    .unwrap();

    let parent_scope = project
        .canonicalize()
        .unwrap()
        .join("src")
        .to_string_lossy()
        .into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [
                FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: "temporary.file".into(),
                    requester: "local".into(),
                    resource: parent_scope.clone(),
                    extent: FilesystemScopeExtent::Directory,
                },
                FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: "temporary.directory".into(),
                    requester: "local".into(),
                    resource: parent_scope,
                    extent: FilesystemScopeExtent::Directory,
                },
            ]
            .into(),
            ..PermissionScopes::default()
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run owned temporary resources");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let lines = normalize(&String::from_utf8_lossy(&run.stdout))
        .lines()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    assert_eq!(
        lines.len(),
        8,
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let paths = [&lines[0], &lines[2], &lines[4], &lines[6]];
    assert!(paths.iter().all(|path| {
        path.starts_with(
            project
                .canonicalize()
                .unwrap()
                .join("src")
                .to_str()
                .unwrap(),
        )
    }));
    assert_eq!(
        paths.iter().collect::<std::collections::HashSet<_>>().len(),
        4
    );
    assert_eq!(
        [&lines[1], &lines[3], &lines[5], &lines[7]],
        ["file-closed", "file-closed", "directory-closed", "released"]
    );
    for path in &paths[..3] {
        assert!(!std::path::Path::new(path).exists());
    }
    assert!(std::path::Path::new(paths[3]).is_file());
    std::fs::remove_file(paths[3]).unwrap();
}

#[cfg(unix)]
#[test]
fn bundled_std_fs_directory_watcher_reports_scoped_create_and_closes() {
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_watcher");
    let home = workspace("std_fs_watcher_home");
    let root = project.join("src/data");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.watcher.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.write; filesystem.metadata; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { Directory, File, FileError, FileWatchEvent } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn ignore(): Void { return; }

fn main(): Void {
    match Directory.watch(Path.of("src/data"), false, 8) with watcher {
        Error(error) => stdout.println("watch-open:" + error.to_string());
        Ok(watcher) => {
            match File.write_text(Path.of("src/data/new.txt"), "one") {
                Error(_) => stdout.println("write-error");
                Ok(_) => {
                    mut seen = false;
                    mut attempts = 0;
                    while attempts < 100 && !seen {
                        match watcher.next() {
                            Ok(event) => match event {
                                FileWatchEvent.Created(_) => { seen = true; ignore(); }
                                FileWatchEvent.Modified(_) => ignore();
                                FileWatchEvent.Removed(_) => ignore();
                                FileWatchEvent.Renamed(_) => ignore();
                                FileWatchEvent.Overflow => ignore();
                                FileWatchEvent.Closed => ignore();
                                FileWatchEvent.Error(_) => ignore();
                            };
                            Error(error) => match error {
                                FileError.WouldBlock => Timer.sleep(10ms);
                                _ => {
                                    stdout.println("watch-next-error");
                                    attempts = 100;
                                    ignore();
                                }
                            };
                        }
                        attempts += 1;
                    }
                    if seen { stdout.println("created"); }
                    else { stdout.println("watch-timeout"); }
                }
            }
            _ = watcher.close();
            match watcher.next() {
                Error(error) => match error {
                    FileError.Closed => stdout.println("closed");
                    _ => stdout.println("close-state-error");
                };
                Ok(_) => stdout.println("close-state-error");
            }
        }
    }
}
"#,
    )
    .unwrap();

    let canonical_root = root.canonicalize().unwrap();
    let file = canonical_root.join("new.txt");
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [FilesystemOperationScope {
                capability: "filesystem.metadata".into(),
                operation: "directory.watch".into(),
                requester: "local".into(),
                resource: canonical_root.to_string_lossy().into_owned(),
                extent: FilesystemScopeExtent::Directory,
            }]
            .into(),
            ..application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
                filesystem_write: [file.to_string_lossy().into_owned()].into(),
                ..Default::default()
            })
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run scoped directory watcher");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "created\nclosed\n",
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), "one");
}

#[cfg(unix)]
#[test]
fn bundled_std_fs_denied_watcher_does_not_consume_resources() {
    let project = workspace("std_fs_watcher_denied");
    let home = workspace("std_fs_watcher_denied_home");
    let root = project.join("src/data");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.watcher.denied.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.metadata; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { Directory, FileError } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    for _ in 0..40 {
        match Directory.watch(Path.of("src/data"), false, 8) with watcher {
            Error(error) => match error {
                FileError.PermissionDenied => stdout.println("denied");
                _ => stdout.println("wrong-error:" + error.to_string());
            };
            Ok(watcher) => {
                stdout.println("unexpected-open");
                _ = watcher.close();
            }
        }
    }
}
"#,
    )
    .unwrap();
    seed_exact_test_consent_with_scopes(&project, &home, Default::default());

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run denied watcher requests");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "denied\n".repeat(40)
    );
}

#[test]
fn bundled_std_fs_async_file_and_directory_operations_return_typed_results() {
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_async_operations");
    let home = workspace("std_fs_async_operations_home");
    std::fs::create_dir_all(project.join("src/data")).unwrap();
    let input = project.join("src/data/input.txt");
    let output = project.join("src/data/output.txt");
    std::fs::write(&input, "source-data").unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.async.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.read; filesystem.write; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { Directory, DirectoryEntry, File, FileError, OpenOptions } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match File.read_text_async(Path.of("src/data/input.txt"), 64) {
        Ok(text) => stdout.println("read:" + text);
        Error(_) => stdout.println("read-error");
    };
    match File.write_text_async(Path.of("src/data/output.txt"), "async") {
        Ok(_) => stdout.println("write-ok");
        Error(error) => stdout.println("write-error:" + error.to_string());
    };
    match File.append_text_async(Path.of("src/data/output.txt"), "-append") {
        Ok(_) => stdout.println("append-ok");
        Error(error) => stdout.println("append-error:" + error.to_string());
    };
    match File.open_async(Path.of("src/data/input.txt"), OpenOptions.read_only()) with file {
        Ok(file) => {
            match file.read_async(2) {
                Ok(bytes) => { stdout.println("read-handle"); stdout.println(bytes.length); }
                Error(_) => stdout.println("read-handle-error");
            };
            match file.read_exact_async(2) {
                Ok(bytes) => { stdout.println("read-exact"); stdout.println(bytes.length); }
                Error(_) => stdout.println("read-exact-error");
            };
            _ = file.close();
        }
        Error(_) => stdout.println("open-error");
    };
    match File.open_async(Path.of("src/data/output.txt"), OpenOptions.read_and_write()) with file {
        Ok(file) => {
            match file.write_async([65 as Byte, 66 as Byte]) {
                Ok(count) => { stdout.println("write-handle"); stdout.println(count); }
                Error(_) => stdout.println("write-handle-error");
            };
            match file.read_async(1) {
                Ok(bytes) => { stdout.println("read-after-write"); stdout.println(bytes.length); }
                Error(_) => stdout.println("read-after-write-error");
            };
            match file.lock_exclusive_async() with locked {
                Ok(locked) => {
                    stdout.println("lock-async-ok");
                    _ = locked.close();
                }
                Error(error) => match error {
                    FileError.Unsupported => stdout.println("lock-async-unsupported");
                    _ => stdout.println("lock-async-error");
                };
            };
            _ = file.close();
        }
        Error(error) => stdout.println("write-open-error:" + error.to_string());
    };
    match File.read_text_async(Path.of("src/data/output.txt"), 64) {
        Ok(text) => stdout.println("final:" + text);
        Error(_) => stdout.println("final-read-error");
    };
    match Directory.entries_async(Path.of("src/data")) with entries {
        Ok(entries) => {
            match entries.next_entry_async() {
                DirectoryEntry.Item(_, _) => stdout.println("entry");
                DirectoryEntry.End => stdout.println("entry-end");
                DirectoryEntry.Error(_) => stdout.println("entry-error");
            };
            _ = entries.close();
        }
        Error(_) => stdout.println("entries-open-error");
    };
    match Directory.walk_async(Path.of("src/data"), 4, 10) with walker {
        Ok(walker) => {
            match walker.next_entry_async() {
                DirectoryEntry.Item(_, _) => stdout.println("walk-item");
                DirectoryEntry.End => stdout.println("walk-end");
                DirectoryEntry.Error(_) => stdout.println("walk-error");
            };
            _ = walker.close();
        }
        Error(_) => stdout.println("walk-open-error");
    };
}
"#,
    )
    .unwrap();

    let input_scope = input.canonicalize().unwrap().to_string_lossy().into_owned();
    let output_scope = output
        .canonicalize()
        .unwrap_or(output.clone())
        .to_string_lossy()
        .into_owned();
    let data_scope = project
        .canonicalize()
        .unwrap()
        .join("src/data")
        .to_string_lossy()
        .into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [
                FilesystemOperationScope {
                    capability: "filesystem.read".into(),
                    operation: "directory.entries".into(),
                    requester: "local".into(),
                    resource: data_scope.clone(),
                    extent: FilesystemScopeExtent::Directory,
                },
                FilesystemOperationScope {
                    capability: "filesystem.read".into(),
                    operation: "directory.walk".into(),
                    requester: "local".into(),
                    resource: data_scope,
                    extent: FilesystemScopeExtent::Descendants,
                },
                FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: "file.lock.exclusive".into(),
                    requester: "local".into(),
                    resource: output_scope.clone(),
                    extent: FilesystemScopeExtent::Exact,
                },
            ]
            .into(),
            ..application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
                filesystem_read: [input_scope.clone(), output_scope.clone()].into(),
                filesystem_write: [output_scope.clone()].into(),
                ..Default::default()
            })
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run async filesystem operations");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let expected = "read:source-data\nwrite-ok\nappend-ok\nread-handle\n2\nread-exact\n2\nwrite-handle\n2\nread-after-write\n1\nlock-async-ok\nfinal:ABync-append\nentry\nwalk-item\n";
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        expected,
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[cfg(unix)]
#[test]
fn bundled_std_fs_async_lock_contention_does_not_block_sibling_filesystem_work() {
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};

    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_async_lock_contention");
    let home = workspace("std_fs_async_lock_contention_home");
    let root = project.join("src/data");
    std::fs::create_dir_all(&root).unwrap();
    let target = root.join("locked.txt");
    let progress = root.join("progress.txt");
    std::fs::write(&target, "locked").unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.async-lock-contention.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.read; filesystem.write; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { File, OpenOptions } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    inmut::strict branches: List<Int32> = [0, 1];
    mut results = Concurrent.each(
        branches,
        (branch: Int32): String => {
            if branch == 0 {
                mut outcome = "open-error";
                match File.open_async(Path.of("src/data/locked.txt"), OpenOptions.read_and_write()) with file {
                    Error(_) => { }
                    Ok(file) => {
                        match file.lock_exclusive_async() with locked {
                            Error(_) => { outcome = "lock-error"; }
                            Ok(locked) => {
                                outcome = "lock-released";
                                _ = locked.close();
                            }
                        }
                        _ = file.close();
                    }
                }
                return outcome;
            } else {
                Timer.sleep(30ms);
                mut outcome = "writer-error";
                match File.write_text_async(Path.of("src/data/progress.txt"), "sibling") {
                    Ok(_) => { outcome = "writer-done"; }
                    Error(_) => { }
                }
                return outcome;
            }
            "unexpected"
        },
        2,
    );
    stdout.println(results[0]);
    stdout.println(results[1]);
}
"#,
    )
    .unwrap();

    let lock_resource = target
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let progress_resource = progress.to_string_lossy().into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [FilesystemOperationScope {
                capability: "filesystem.write".into(),
                operation: "file.lock.exclusive".into(),
                requester: "local".into(),
                resource: lock_resource.clone(),
                extent: FilesystemScopeExtent::Exact,
            }]
            .into(),
            ..application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
                filesystem_read: [lock_resource.clone()].into(),
                filesystem_write: [lock_resource.clone(), progress_resource.clone()].into(),
                ..Default::default()
            })
        },
    );

    let host_lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&target)
        .unwrap();
    let lock_result = unsafe { libc::flock(host_lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    assert_eq!(lock_result, 0, "acquire the external contention lock");

    let mut command = TestCommand::new(compiler());
    command
        .args(["run", "."])
        .current_dir(&project)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_test_home(&mut command, &home);
    let mut child = command
        .spawn()
        .expect("start async lock contention fixture");

    let deadline = Instant::now() + STARTUP_TIMEOUT;
    while !progress.exists() && Instant::now() < deadline {
        if let Some(status) = child.try_wait().expect("poll Zirk process") {
            let output = child
                .wait_with_output()
                .expect("collect early child output");
            panic!(
                "Zirk exited before sibling write (status {status}); stdout: {}; stderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let sibling_progressed_while_locked = progress.exists();

    let unlock_result = unsafe { libc::flock(host_lock.as_raw_fd(), libc::LOCK_UN) };
    assert_eq!(unlock_result, 0, "release the external contention lock");
    drop(host_lock);

    let output = wait_within_limit(child).expect("collect async lock output");
    assert!(
        sibling_progressed_while_locked,
        "the sibling async write should finish while the host still holds the lock; stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "lock-released\nwriter-done\n"
    );
}

#[cfg(unix)]
#[test]
fn bundled_std_fs_async_watcher_suspends_one_concurrent_branch() {
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_async_watcher");
    let home = workspace("std_fs_async_watcher_home");
    let root = project.join("src/data");
    std::fs::create_dir_all(&root).unwrap();
    let event_path = root.join("async-event.txt");
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.async-watcher.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.read; filesystem.write; filesystem.metadata; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { Directory, File } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn ignore(): Void { return; }

fn main(): Void {
    inmut::strict branches: List<Int32> = [0, 1, 2];
    mut results = Concurrent.each(
        branches,
        (branch: Int32): String => {
            if branch == 0 {
                mut outcome = "watch-open-error";
                match Directory.watch(Path.of("src/data"), false, 8) with watcher {
                    Error(_) => { }
                    Ok(watcher) => {
                        match watcher.next_async() {
                            Ok(_) => { outcome = "watcher-event"; ignore(); }
                            Error(_) => { outcome = "watcher-error"; ignore(); }
                        };
                        _ = watcher.close();
                    }
                };
                return outcome;
            } else {
                if branch == 1 {
                    Timer.sleep(40ms);
                    return match File.write_text_async(Path.of("src/data/async-event.txt"), "event") {
                        Ok(_) => "writer-done";
                        Error(_) => "writer-error";
                    };
                } else {
                    return match File.read_text_async(Path.of("src/data/missing.txt"), 64) {
                        Ok(_) => "unexpected-read";
                        Error(_) => "read-error";
                    };
                }
            }
            "unexpected"
        },
        2,
    );
    stdout.println(results[0]);
    stdout.println(results[1]);
    stdout.println(results[2]);
}
"#,
    )
    .unwrap();

    let root_scope = root.canonicalize().unwrap().to_string_lossy().into_owned();
    let event_scope = event_path.to_string_lossy().into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [FilesystemOperationScope {
                capability: "filesystem.metadata".into(),
                operation: "directory.watch".into(),
                requester: "local".into(),
                resource: root_scope,
                extent: FilesystemScopeExtent::Directory,
            }]
            .into(),
            ..application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
                filesystem_read: [root.join("missing.txt").to_string_lossy().into_owned()].into(),
                filesystem_write: [event_scope].into(),
                ..Default::default()
            })
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run async watcher branches");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "watcher-event\nwriter-done\nread-error\n"
    );
    assert_eq!(std::fs::read_to_string(event_path).unwrap(), "event");
}

#[cfg(unix)]
#[test]
fn bundled_std_fs_recursive_watcher_ignores_symlink_target_events() {
    use std::os::unix::fs::symlink;
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_recursive_watcher");
    let home = workspace("std_fs_recursive_watcher_home");
    let root = project.join("src/data");
    let nested = root.join("nested");
    let outside = project.join("outside");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir(&outside).unwrap();
    symlink(&outside, root.join("escape")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.recursive-watcher.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.write; filesystem.metadata; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { Directory, File, FileError, FileWatchEvent } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn ignore(): Void { return; }

fn main(): Void {
    match Directory.watch(Path.of("src/data"), true, 32) with watcher {
        Error(error) => stdout.println("watch-open:" + error.to_string());
        Ok(watcher) => {
            match File.write_text(Path.of("src/data/nested/inside.txt"), "inside") {
                Error(_) => stdout.println("inside-write-error");
                Ok(_) => {
                    mut seen = false;
                    mut attempts = 0;
                    while attempts < 100 && !seen {
                        match watcher.next() {
                            Ok(event) => match event {
                                FileWatchEvent.Created(_) => { seen = true; ignore(); }
                                FileWatchEvent.Modified(_) => ignore();
                                FileWatchEvent.Removed(_) => ignore();
                                FileWatchEvent.Renamed(_) => ignore();
                                FileWatchEvent.Overflow => ignore();
                                FileWatchEvent.Closed => ignore();
                                FileWatchEvent.Error(_) => ignore();
                            };
                            Error(error) => match error {
                                FileError.WouldBlock => Timer.sleep(10ms);
                                _ => { attempts = 100; ignore(); }
                            };
                        }
                        attempts += 1;
                    }
                    if seen { stdout.println("nested-event"); }
                    else { stdout.println("nested-missing"); }
                }
            }
            for _ in 0..40 {
                match watcher.next() {
                    Ok(_) => ignore();
                    Error(_) => Timer.sleep(5ms);
                }
            }
            match File.write_text(Path.of("src/data/escape/secret.txt"), "outside") {
                Error(_) => stdout.println("outside-write-error");
                Ok(_) => {
                    mut leaked = false;
                    mut attempts = 0;
                    while attempts < 100 && !leaked {
                        match watcher.next() {
                            Ok(_) => { leaked = true; ignore(); }
                            Error(error) => match error {
                                FileError.WouldBlock => Timer.sleep(10ms);
                                _ => { attempts = 100; ignore(); }
                            };
                        }
                        attempts += 1;
                    }
                    if leaked { stdout.println("external-event-leaked"); }
                    else { stdout.println("external-event-contained"); }
                }
            }
            _ = watcher.close();
        }
    }
}
"#,
    )
    .unwrap();

    let canonical_root = root.canonicalize().unwrap();
    let canonical_outside = outside.canonicalize().unwrap();
    let inside_file = canonical_root.join("nested/inside.txt");
    let external_file = canonical_outside.join("secret.txt");
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [FilesystemOperationScope {
                capability: "filesystem.metadata".into(),
                operation: "directory.watch".into(),
                requester: "local".into(),
                resource: canonical_root.to_string_lossy().into_owned(),
                extent: FilesystemScopeExtent::Descendants,
            }]
            .into(),
            ..application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
                filesystem_write: [
                    inside_file.to_string_lossy().into_owned(),
                    external_file.to_string_lossy().into_owned(),
                ]
                .into(),
                ..Default::default()
            })
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run recursive directory watcher");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "nested-event\nexternal-event-contained\n",
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(std::fs::read_to_string(external_file).unwrap(), "outside");
}

#[cfg(unix)]
#[test]
fn bundled_std_fs_advisory_locks_are_scoped_nonblocking_and_released() {
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_lock");
    let home = workspace("std_fs_lock_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let target = project.join("src/locked.txt");
    std::fs::write(&target, "lock target").unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.lock.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.read; filesystem.write; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { File, FileError, OpenOptions } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match File.open(Path.of("src/locked.txt"), OpenOptions.read_and_write()) {
        Ok(first) => {
            match File.open(Path.of("src/locked.txt"), OpenOptions.read_and_write()) {
                Ok(second) => {
                    match first.lock_shared() {
                        Ok(shared) => {
                            stdout.println("shared");
                            match second.try_lock_exclusive() {
                                Error(error) => match error {
                                    FileError.WouldBlock => stdout.println("would-block");
                                    _ => stdout.println("try-wrong-error");
                                };
                                Ok(_) => stdout.println("exclusive-did-not-block");
                            }
                            _ = shared.close();
                            match second.try_lock_exclusive() {
                                Ok(exclusive) => {
                                    stdout.println("exclusive-after-release");
                                    _ = exclusive.close();
                                }
                                Error(_) => stdout.println("exclusive-after-release-failed");
                            }
                        }
                        Error(_) => stdout.println("shared-lock-failed");
                    }
                    _ = first.close();
                    _ = second.close();
                }
                Error(_) => stdout.println("second-open-failed");
            }
        }
        Error(_) => stdout.println("first-open-failed");
    }
}
"#,
    )
    .unwrap();

    let resource = target
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [
                FilesystemOperationScope {
                    capability: "filesystem.read".into(),
                    operation: "file.lock.shared".into(),
                    requester: "local".into(),
                    resource: resource.clone(),
                    extent: FilesystemScopeExtent::Exact,
                },
                FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: "file.lock.exclusive".into(),
                    requester: "local".into(),
                    resource: resource.clone(),
                    extent: FilesystemScopeExtent::Exact,
                },
            ]
            .into(),
            ..application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
                filesystem_read: [resource.clone()].into(),
                filesystem_write: [resource].into(),
                ..Default::default()
            })
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run managed advisory locks");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "shared\nwould-block\nexclusive-after-release\n"
    );
    assert_eq!(std::fs::read_to_string(target).unwrap(), "lock target");
}

#[cfg(unix)]
#[test]
fn bundled_std_fs_move_checks_both_paths_and_replacement_intent() {
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_move_scopes");
    let home = workspace("std_fs_move_scopes_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("src/source.txt"), "move-me").unwrap();
    std::fs::write(project.join("src/collision.txt"), "keep-me").unwrap();
    std::fs::write(project.join("src/replacement.txt"), "new-value").unwrap();
    std::fs::write(project.join("src/replaced.txt"), "old-value").unwrap();
    std::fs::write(project.join("src/denied.txt"), "denied-move").unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.move.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.write; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { Directory, FileError } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match Directory.move(Path.of("src/source.txt"), Path.of("src/moved.txt"), false) {
        Ok(_) => stdout.println("moved");
        Error(error) => stdout.println(error.to_string());
    }
    match Directory.move(Path.of("src/moved.txt"), Path.of("src/collision.txt"), false) {
        Error(error) => match error {
            FileError.AlreadyExists => stdout.println("collision-preserved");
            _ => stdout.println("collision-wrong-error");
        };
        Ok(_) => stdout.println("collision-overwritten");
    }
    match Directory.move(Path.of("src/replacement.txt"), Path.of("src/replaced.txt"), true) {
        Ok(_) => stdout.println("replaced");
        Error(_) => stdout.println("replace-error");
    }
    match Directory.move(Path.of("src/denied.txt"), Path.of("src/denied-destination.txt"), false) {
        Error(error) => match error {
            FileError.PermissionDenied => stdout.println("destination-denied");
            _ => stdout.println("destination-wrong-error");
        };
        Ok(_) => stdout.println("destination-was-authorized");
    }
}
"#,
    )
    .unwrap();

    let root = project.canonicalize().unwrap().join("src");
    let scope = |name: &str| root.join(name).to_string_lossy().into_owned();
    let mut scopes = Vec::new();
    for name in [
        "source.txt",
        "moved.txt",
        "collision.txt",
        "replacement.txt",
        "replaced.txt",
        "denied.txt",
    ] {
        scopes.push(FilesystemOperationScope {
            capability: "filesystem.write".into(),
            operation: if name == "moved.txt" || name == "collision.txt" || name == "replaced.txt" {
                "directory.move.destination".into()
            } else {
                "directory.move.source".into()
            },
            requester: "local".into(),
            resource: scope(name),
            extent: FilesystemScopeExtent::Exact,
        });
    }
    scopes.push(FilesystemOperationScope {
        capability: "filesystem.write".into(),
        operation: "directory.move.source".into(),
        requester: "local".into(),
        resource: scope("moved.txt"),
        extent: FilesystemScopeExtent::Exact,
    });
    scopes.push(FilesystemOperationScope {
        capability: "filesystem.write".into(),
        operation: "directory.move.replace".into(),
        requester: "local".into(),
        resource: scope("replaced.txt"),
        extent: FilesystemScopeExtent::Exact,
    });
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: scopes.into_iter().collect(),
            ..PermissionScopes::default()
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run scoped directory moves");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "moved\ncollision-preserved\nreplaced\ndestination-denied\n",
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(!project.join("src/source.txt").exists());
    assert_eq!(
        std::fs::read_to_string(project.join("src/moved.txt")).unwrap(),
        "move-me"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("src/collision.txt")).unwrap(),
        "keep-me"
    );
    assert!(!project.join("src/replacement.txt").exists());
    assert_eq!(
        std::fs::read_to_string(project.join("src/replaced.txt")).unwrap(),
        "new-value"
    );
    assert!(project.join("src/denied.txt").exists());
    assert!(!project.join("src/denied-destination.txt").exists());
}

#[cfg(windows)]
#[test]
fn bundled_std_fs_windows_no_replace_move_publishes_the_source() {
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_windows_move");
    let home = workspace("std_fs_windows_move_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let source = project.join("src/source.txt");
    let destination = project.join("src/destination.txt");
    std::fs::write(&source, "keep-source").unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.windows-move.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.write; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { Directory, FileError } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match Directory.move(Path.of("src/source.txt"), Path.of("src/destination.txt"), false) {
        Ok(_) => stdout.println("move-succeeded");
        Error(error) => match error {
            _ => stdout.println("move-error:" + error.to_string());
        };
    }
}
"#,
    )
    .unwrap();

    let canonical = project.canonicalize().unwrap().join("src");
    let scopes = [
        ("directory.move.source", source.clone()),
        ("directory.move.destination", destination.clone()),
    ]
    .into_iter()
    .map(|(operation, path)| FilesystemOperationScope {
        capability: "filesystem.write".into(),
        operation: operation.into(),
        requester: "local".into(),
        resource: canonical
            .join(path.file_name().unwrap())
            .to_string_lossy()
            .into_owned(),
        extent: FilesystemScopeExtent::Exact,
    })
    .collect();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: scopes,
            ..PermissionScopes::default()
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command.output().expect("run Windows move");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "move-succeeded\n",
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(!source.exists());
    assert_eq!(std::fs::read_to_string(destination).unwrap(), "keep-source");
}

#[test]
fn bundled_std_fs_denial_is_catchable_and_preserves_existing_contents() {
    let project = workspace("std_fs_denied");
    let home = workspace("std_fs_denied_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let input = project.join("src/input.txt");
    let approved_input = project.join("src/approved.txt");
    std::fs::write(&input, "private input").unwrap();
    std::fs::write(&approved_input, "approved input").unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.denied.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.read; filesystem.write; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { File, FileError } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match File.read_text(Path.of("src/approved.txt"), 128) {
        Ok(_) => stdout.println("read-approved");
        Error(_) => stdout.println("approved-read-error");
    }
    match File.read_text(Path.of("src/input.txt"), 128) {
        Ok(_) => stdout.println("unexpected-read");
        Error(error) => match error {
            FileError.PermissionDenied => stdout.println("read-denied");
            _ => stdout.println("read-wrong-error");
        };
    }
    match File.write_text(Path.of("src/approved.txt"), "replace") {
        Ok(_) => stdout.println("unexpected-write");
        Error(error) => match error {
            FileError.PermissionDenied => stdout.println("write-denied");
            _ => stdout.println("write-wrong-error");
        };
    }
    stdout.println("continued");
}

"#,
    )
    .unwrap();

    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
            filesystem_read: [approved_input
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .into_owned()]
            .into(),
            ..Default::default()
        }),
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command
        .output()
        .expect("run filesystem calls without consent");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "read-approved\nread-denied\nwrite-denied\ncontinued\n"
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stderr.contains(&format!(
        "attempted but denied filesystem.read for {}",
        escape_display(&input.canonicalize().unwrap().display().to_string())
    )));
    assert!(stderr.contains(&format!(
        "attempted but denied filesystem.write for {}",
        escape_display(&approved_input.canonicalize().unwrap().display().to_string())
    )));
    assert!(stderr.contains("requested by std.fs.denied.fixture (application)"));
    assert_eq!(std::fs::read_to_string(input).unwrap(), "private input");
    assert_eq!(
        std::fs::read_to_string(approved_input).unwrap(),
        "approved input"
    );
}

#[test]
fn bundled_std_fs_metadata_consent_does_not_authorize_content_reads() {
    let project = workspace("std_fs_metadata_only");
    let home = workspace("std_fs_metadata_only_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let input = project.join("src/input.txt");
    std::fs::write(&input, "secret contents").unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.metadata.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.metadata; filesystem.read; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { File, FileError } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match File.metadata_for(Path.of("src/input.txt")) {
        Ok(metadata) => stdout.println(metadata.size());
        Error(error) => stdout.println(error.to_string());
    }
    match File.exists(Path.of("src/missing.txt")) {
        Ok(exists) => stdout.println(exists.to_string());
        Error(_) => stdout.println("missing-check-error");
    }
    match File.exists(Path.of("src/unapproved.txt")) {
        Error(error) => match error {
            FileError.PermissionDenied => stdout.println("exists-denied");
            _ => stdout.println("wrong-exists-error");
        };
        _ => stdout.println("unexpected-exists-result");
    }
    match File.read_text(Path.of("src/input.txt"), 128) {
        Ok(_) => stdout.println("unexpected-content-access");
        Error(error) => match error {
            FileError.PermissionDenied => stdout.println("content-denied");
            _ => stdout.println("wrong-content-error");
        };
    }
}
"#,
    )
    .unwrap();

    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
            filesystem_metadata: [
                input.canonicalize().unwrap().to_string_lossy().into_owned(),
                project
                    .canonicalize()
                    .unwrap()
                    .join("src/missing.txt")
                    .to_string_lossy()
                    .into_owned(),
            ]
            .into(),
            ..Default::default()
        }),
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command
        .output()
        .expect("run filesystem calls with metadata-only consent");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "15\nfalse\nexists-denied\ncontent-denied\n"
    );
    let unapproved_metadata_scope = project.canonicalize().unwrap().join("src/unapproved.txt");
    assert!(String::from_utf8_lossy(&run.stderr).contains(&format!(
        "attempted but denied filesystem.metadata for {}",
        escape_display(&unapproved_metadata_scope.display().to_string())
    )));
    assert!(String::from_utf8_lossy(&run.stderr).contains(&format!(
        "attempted but denied filesystem.read for {}",
        escape_display(&input.canonicalize().unwrap().display().to_string())
    )));
}

#[test]
fn bundled_std_fs_metadata_snapshot_and_readonly_mutation_use_separate_authority() {
    use zirk_runtime_core::permission_grant::{
        FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes,
    };

    let project = workspace("std_fs_readonly_metadata");
    let home = workspace("std_fs_readonly_metadata_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let target = project.join("src/target.txt");
    std::fs::write(&target, "content").unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"std.fs.readonly.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { filesystem.metadata; filesystem.write; }\n",
    )
    .unwrap();
    write_entry(
        project.join("src/main.zrk"),
        r#"
import { File } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match File.metadata_for(Path.of("src/target.txt")) {
        Ok(metadata) => stdout.println(metadata.is_file().to_string());
        Error(_) => stdout.println("metadata-error");
    }
    match File.set_readonly(Path.of("src/target.txt"), true) {
        Ok(_) => stdout.println("readonly-set");
        Error(error) => stdout.println("readonly-set-error:" + error.to_string());
    }
    match File.metadata_for(Path.of("src/target.txt")) {
        Ok(metadata) => stdout.println(metadata.is_readonly().to_string());
        Error(_) => stdout.println("readonly-metadata-error");
    }
    match File.set_readonly(Path.of("src/target.txt"), false) {
        Ok(_) => stdout.println("readonly-cleared");
        Error(error) => stdout.println("readonly-clear-error:" + error.to_string());
    }
}
"#,
    )
    .unwrap();

    let resource = target
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    seed_exact_test_consent_with_scopes(
        &project,
        &home,
        PermissionScopes {
            filesystem_operations: [FilesystemOperationScope {
                capability: "filesystem.write".into(),
                operation: "file.set_readonly".into(),
                requester: "local".into(),
                resource: resource.clone(),
                extent: FilesystemScopeExtent::Exact,
            }]
            .into(),
            ..application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
                filesystem_metadata: [resource].into(),
                ..Default::default()
            })
        },
    );

    let mut command = TestCommand::new(compiler());
    command.args(["run", "."]).current_dir(&project);
    configure_test_home(&mut command, &home);
    let run = command
        .output()
        .expect("run scoped metadata and readonly changes");
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&run.stdout)),
        "true\nreadonly-set\ntrue\nreadonly-cleared\n"
    );
    assert!(!std::fs::metadata(target).unwrap().permissions().readonly());
}

#[test]
fn collections_prefixed_names_are_reserved_only_beside_the_bundled_pipeline() {
    let output = zirk_with_env(
        "import { stdout } from std.io;\n\
         import { List } from std.collections;\n\
         fn __zirk_iter_map(value: Int32): Int32 { return value; }\n\
         fn main(): Void {\n\
             mut list: List<Int32> = [1];\n\
             for value in list.take(1) { stdout.println(value.to_string()); }\n\
         }\n\
         main();\n",
        "collections_reserved_prefix",
        &[],
    );
    assert_ne!(output.status, 0);
    assert!(
        output
            .stderr
            .contains("`__zirk_iter_map` uses a reserved name"),
        "stderr:\n{}",
        output.stderr
    );
}

#[test]
fn collections_conversions_reject_keys_that_are_not_admitted() {
    let output = zirk_with_env(
        "import { List } from std.collections;\n\
         fn main(): Void {\n\
             mut inner: List<Int32> = [1];\n\
             mut outer: List<List<Int32>> = [inner];\n\
             mut pairs: List<Tuple<List<Int32>, Int32>> = [(inner, 1)];\n\
             inmut set: Set<List<Int32>> = outer.to_set();\n\
             inmut map: Map<List<Int32>, Int32> = pairs.to_map();\n\
         }\n\
         main();\n",
        "collections_unadmitted_keys",
        &[],
    );
    assert_ne!(output.status, 0);
    for expected in [
        "`Set` cannot use `List<Int32>` as its element type",
        "`Map` cannot use `List<Int32>` as its key type",
    ] {
        assert!(
            output.stderr.contains(expected),
            "stderr:\n{}",
            output.stderr
        );
    }
}

#[test]
fn temporal_library_corpus_programs_run_natively() {
    for name in [
        "temporal_period_arithmetic",
        "temporal_durations",
        "temporal_clocks",
        "temporal_monotonic_clock",
        "generic_class_built_in_generic_code",
        "duration_negation_as_argument",
        "temporal_duration_period_members",
        "temporal_pattern_parsing",
        "temporal_zones",
        "temporal_typed_values",
    ] {
        let source = corpus("valid").join(format!("{name}.zrk"));
        let output = zirk_with_runtime_env("run", &source, name, &format!("{name}.zrk"), &[], &[]);
        assert_eq!(
            output.status, 0,
            "{name}\nstdout:\n{}\nstderr:\n{}",
            output.stdout, output.stderr
        );
        let expected = std::fs::read_to_string(corpus("valid").join(format!("{name}.out")))
            .expect("the program has an expected output");
        assert_eq!(normalize(&output.stdout), normalize(&expected), "{name}");
    }
}

#[test]
fn timer_resources_wait_on_the_host_clock_and_end_on_close_or_cancellation() {
    let source = corpus("host").join("temporal_timers_host.zrk");
    let output = zirk_with_runtime_env(
        "run",
        &source,
        "temporal_timers_host",
        "temporal_timers_host.zrk",
        &[],
        &[],
    );
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "after\ntrue\nClosed\ncancelled\nClosed\nClosed\nClosed\ntrue\ndone\n"
    );
}

#[test]
fn the_system_time_zone_is_read_from_the_host_and_never_assumed() {
    let source = corpus("host").join("temporal_system_zone.zrk");
    for (tz, expected) in [
        ("Europe/Madrid", "Europe/Madrid"),
        ("Not/AZone", "no valid zone"),
        ("", "no valid zone"),
    ] {
        let output = zirk_with_runtime_env(
            "run",
            &source,
            "temporal_system_zone",
            "temporal_system_zone.zrk",
            &[],
            &[("TZ", tz)],
        );
        assert_eq!(output.status, 0, "{tz}: {}", output.stderr);
        assert_eq!(
            normalize(&output.stdout),
            format!("true\n0\n{expected}\n"),
            "{tz}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_clock_uses_the_host_offset_of_its_own_instant() {
    let source = corpus("host").join("temporal_host_offset.zrk");
    let output = zirk_with_runtime_env(
        "run",
        &source,
        "temporal_host_offset",
        "temporal_host_offset.zrk",
        &[],
        &[("TZ", "Europe/Madrid")],
    );
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        "2026-01-16T00:30:00\n2026-07-16T01:30:00\nP14M\nP14M P14M\n"
    );
}

/// Consent given to the application's own code.
fn application_scopes(
    resources: zirk_runtime_core::permission_grant::ResourceScopes,
) -> zirk_runtime_core::permission_grant::PermissionScopes {
    zirk_runtime_core::permission_grant::PermissionScopes {
        requesters: [("local".to_owned(), resources)].into(),
        ..Default::default()
    }
}

/// Writes a project with two local dependencies, locks it, and returns the
/// project and an isolated home.
fn two_package_project(name: &str, app: &str, alpha: &str, beta: &str) -> (PathBuf, PathBuf) {
    let project = workspace(name);
    let home = workspace(&format!("{name}_home"));
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        "project { name: \"requester.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { environment.read; }\ndependencies { acme.alpha: { from: \"path:vendor/alpha\"; version: \"^1.0\"; } acme.beta: { from: \"path:vendor/beta\"; version: \"^1.0\"; } }\n",
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), app).unwrap();
    for (package, source) in [("alpha", alpha), ("beta", beta)] {
        let root = project.join("vendor").join(package);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join(".zkinit"),
            format!(
                "project {{ name: \"acme.{package}\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }}\nrequires {{ environment.read; }}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            root.join("src/package.zrk"),
            format!("package acme.{package};\n{source}"),
        )
        .unwrap();
    }
    let install = TestCommand::new(compiler())
        .arg("install")
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("lock local dependencies");
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );
    (project, home)
}

fn run_with_shared_value(project: &Path, home: &Path) -> String {
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("PATH", std::env::var_os("PATH").expect("toolchain PATH"))
        .env("SHARED_VALUE", "value")
        .output()
        .expect("run the requester fixture");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    normalize(&String::from_utf8(output.stdout).unwrap())
}

fn seed_shared_value_consent(project: &Path, home: &Path, requester: &str) {
    let mut scopes = zirk_runtime_core::permission_grant::PermissionScopes::default();
    scopes
        .of_mut(requester)
        .environment_read
        .insert("SHARED_VALUE".into());
    seed_exact_test_consent_with_scopes(project, home, scopes);
}

/// Each package reads the same variable directly, from a closure it hands to
/// the application, from a closure the application hands to it, through a
/// generic, from a task, and from a default argument evaluated at the
/// application's call site.
fn requester_fixture(name: &str) -> (PathBuf, PathBuf) {
    let package = |prefix: &str| {
        format!(
            r#"import {{ Env }} from std.environment;
import {{ stdout }} from std.io;
fn {prefix}_report(who: String): Void {{
    match Env.get("SHARED_VALUE") {{
        Ok(_) => stdout.println(who + " allowed");
        Error(_) => stdout.println(who + " denied");
    }}
}}
share fn {prefix}_default(
    value: String = match Env.get("SHARED_VALUE") {{ Ok(_) => "allowed", Error(_) => "denied" }}
): Void {{
    stdout.println("{prefix} default " + value);
}}
share fn {prefix}_direct(): Void {{ {prefix}_report("{prefix} direct"); }}
share fn {prefix}_closure(): Fn() => Void {{
    return (): Void => {{ {prefix}_report("{prefix} closure"); }};
}}
share fn {prefix}_call(action: Fn() => Void): Void {{
    action();
    {prefix}_report("{prefix} after callback");
}}
share fn {prefix}_generic<T>(value: T): T {{ {prefix}_report("{prefix} generic"); return value; }}
share fn {prefix}_task(): Void {{
    concurrent {{
        spawn {prefix}_report("{prefix} task");
    }}
}}
"#
        )
    };
    let app = r#"import { alpha_direct, alpha_closure, alpha_call, alpha_generic, alpha_task, alpha_default } from acme.alpha;
import { beta_direct } from acme.beta;
import { Env } from std.environment;
import { stdout } from std.io;
fn report(who: String): Void {
    match Env.get("SHARED_VALUE") {
        Ok(_) => stdout.println(who + " allowed");
        Error(_) => stdout.println(who + " denied");
    }
}
report("app");
alpha_direct();
report("app after package");
mut closure = alpha_closure();
closure();
alpha_call((): Void => { report("app callback"); });
mut echoed = alpha_generic(1);
alpha_task();
alpha_default();
beta_direct();
report("app at end");
"#;
    two_package_project(name, app, &package("alpha"), &package("beta"))
}

#[test]
fn application_consent_does_not_authorize_a_dependency() {
    let (project, home) = requester_fixture("requester_application_consent");
    seed_shared_value_consent(&project, &home, "local");
    assert_eq!(
        run_with_shared_value(&project, &home),
        "app allowed\n\
         alpha direct denied\n\
         app after package allowed\n\
         alpha closure denied\n\
         app callback allowed\n\
         alpha after callback denied\n\
         alpha generic denied\n\
         alpha task denied\n\
         alpha default denied\n\
         beta direct denied\n\
         app at end allowed\n"
    );
}

#[test]
fn dependency_consent_authorizes_neither_the_application_nor_another_dependency() {
    let (project, home) = requester_fixture("requester_dependency_consent");
    seed_shared_value_consent(&project, &home, "acme.alpha");
    assert_eq!(
        run_with_shared_value(&project, &home),
        "app denied\n\
         alpha direct allowed\n\
         app after package denied\n\
         alpha closure allowed\n\
         app callback denied\n\
         alpha after callback allowed\n\
         alpha generic allowed\n\
         alpha task allowed\n\
         alpha default allowed\n\
         beta direct denied\n\
         app at end denied\n"
    );
}

/// Each way of reaching a dependency's native `_exit`, which ends the process
/// with status 7 if it ever runs.
fn native_consent_fixture(name: &str) -> (PathBuf, PathBuf) {
    let alpha = r#"extern "C" fn _exit(status: Int32): Void;
share fn quit(): Void { unsafe { commit { _exit(7); } } }
share fn quitter(): Fn() => Void { return (): Void => { quit(); }; }
share fn quit_generic<T>(value: T): T { unsafe { commit { _exit(7); } } return value; }
share fn quit_status(status: Int32): Int32 { unsafe { commit { _exit(status); } } return status; }
"#;
    let app = r#"import { quit, quitter, quit_generic, quit_status } from acme.alpha;
import { stdout } from std.io;
try { quit(); } catch PermissionDeniedError(_) { stdout.println("direct denied"); }
mut closure = quitter();
try { closure(); } catch PermissionDeniedError(_) { stdout.println("closure denied"); }
try { mut echoed = quit_generic(1); } catch PermissionDeniedError(_) { stdout.println("generic denied"); }
try { mut sum = 1 + quit_status(7); } catch PermissionDeniedError(_) { stdout.println("expression denied"); }
try { unsafe { commit { _exit(7); } } } catch PermissionDeniedError(_) { stdout.println("dependency declaration denied"); }
stdout.println("finished");
"#;
    let (project, home) = two_package_project(name, app, alpha, "");
    let manifest = project.join("vendor/alpha/.zkinit");
    let source = std::fs::read_to_string(&manifest).unwrap().replace(
        "requires { environment.read; }",
        "requires { native.call; }",
    );
    std::fs::write(&manifest, source).unwrap();
    relock(&project, &home);
    (project, home)
}

fn relock(project: &Path, home: &Path) {
    let output = TestCommand::new(compiler())
        .arg("install")
        .current_dir(project)
        .env("HOME", home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("lock the edited dependency");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn run_native_consent_fixture(project: &Path, home: &Path) -> std::process::Output {
    TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("PATH", std::env::var_os("PATH").expect("toolchain PATH"))
        .output()
        .expect("run the native consent fixture")
}

#[test]
fn a_dependency_native_call_never_runs_without_consent() {
    let (project, home) = native_consent_fixture("native_call_denied");
    // Consent given to the application is not the dependency's.
    let mut scopes = zirk_runtime_core::permission_grant::PermissionScopes::default();
    scopes.of_mut("local").native_call = true;
    seed_exact_test_consent_with_scopes(&project, &home, scopes);
    let output = run_native_consent_fixture(&project, &home);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{:?} {stderr}", output.status);
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "direct denied\n\
         closure denied\n\
         generic denied\n\
         expression denied\n\
         dependency declaration denied\n\
         finished\n"
    );
    assert!(
        stderr.contains("denied native.call for native functions (requested by acme.alpha"),
        "{stderr}"
    );
}

#[test]
fn an_approved_dependency_native_call_runs() {
    let (project, home) = native_consent_fixture("native_call_approved");
    let mut scopes = zirk_runtime_core::permission_grant::PermissionScopes::default();
    scopes.of_mut("acme.alpha").native_call = true;
    seed_exact_test_consent_with_scopes(&project, &home, scopes);
    let output = run_native_consent_fixture(&project, &home);
    assert_eq!(
        output.status.code(),
        Some(7),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn permissions_report(project: &Path, home: &Path, command: &str) -> String {
    let output = TestCommand::new(compiler())
        .args(["permissions", command, "."])
        .current_dir(project)
        .env("HOME", home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run a permissions report");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn inspection_and_diff_report_added_and_removed_native_declarations() {
    let (project, home) = native_consent_fixture("native_declaration_report");
    let inspected = permissions_report(&project, &home, "inspect");
    assert!(
        inspected.contains("Native declarations:\n  acme.alpha\n    _exit\n"),
        "{inspected}"
    );

    // The launcher hands the declarations to the runtime, which signs them
    // into every approval it saves.
    let runtime = zirk_cli::approvals::runtime_environment_for_path(&project)
        .unwrap()
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&runtime["ZIRK_RUNTIME_NATIVE_DECLARATIONS_FILE"]).unwrap(),
        r#"{"acme.alpha":["_exit"]}"#
    );
    let seeded = {
        let mut scopes = zirk_runtime_core::permission_grant::PermissionScopes::default();
        scopes.of_mut("acme.alpha").native_call = true;
        scopes
            .native_declarations
            .insert("acme.alpha".into(), ["_exit".into()].into());
        scopes
    };
    seed_exact_test_consent_with_scopes(&project, &home, seeded);
    let unchanged = permissions_report(&project, &home, "diff");
    assert!(
        unchanged.contains("Native declarations since the last approval:\n  (no changes)\n"),
        "{unchanged}"
    );

    let source = project.join("vendor/alpha/src/package.zrk");
    let original = std::fs::read_to_string(&source).unwrap();
    std::fs::write(
        &source,
        format!("{original}extern \"C\" fn getpid(): Int32;\n"),
    )
    .unwrap();
    relock(&project, &home);
    let added = permissions_report(&project, &home, "diff");
    assert!(added.contains("  added: getpid (acme.alpha)\n"), "{added}");
    assert!(!added.contains("removed:"), "{added}");

    std::fs::write(&source, "package acme.alpha;\n").unwrap();
    relock(&project, &home);
    let removed = permissions_report(&project, &home, "diff");
    assert!(
        removed.contains("  removed: _exit (acme.alpha)\n"),
        "{removed}"
    );
    assert!(!removed.contains("added:"), "{removed}");
}

#[test]
#[cfg(unix)]
fn permission_reports_keep_hostile_text_on_its_own_line() {
    let hostile = "x\n  forged: line\u{1b}[2J\u{2028}\u{202e}y";
    let visible = r"x\n  forged: line\u{1b}[2J\u{2028}\u{202e}y";
    let (project, home) = two_package_project("hostile_report_text", "", "", "");
    let manifest = project.join(".zkinit");
    let source = std::fs::read_to_string(&manifest)
        .unwrap()
        .replace("requester.fixture", "requester\u{202e}fixture");
    std::fs::write(&manifest, source).unwrap();
    let mut scopes = zirk_runtime_core::permission_grant::PermissionScopes::default();
    scopes.of_mut("local").environment_read = [hostile.to_owned()].into();
    scopes.of_mut(hostile).environment_read = ["VALUE".into()].into();
    scopes
        .native_declarations
        .insert(hostile.into(), [hostile.to_owned()].into());
    seed_exact_test_consent_with_scopes(&project, &home, scopes);

    let mut reports = String::new();
    for command in ["inspect", "diff"] {
        let report = permissions_report(&project, &home, command);
        assert!(report.contains(visible), "{command}: {report}");
        reports.push_str(&report);
    }
    // Revoking writes the saved scopes to history, with the acting user.
    let revoke = TestCommand::new(compiler())
        .args(["permissions", "revoke", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("USER", hostile)
        .output()
        .expect("revoke the seeded consent");
    assert!(revoke.status.success());
    reports.push_str(&String::from_utf8_lossy(&revoke.stdout));
    let history = permissions_report(&project, &home, "history");
    assert!(history.contains(&format!("by {visible} ")), "{history}");
    reports.push_str(&history);

    assert!(reports.contains(r"requester\u{202e}fixture"), "{reports}");
    assert!(
        !reports.contains(['\u{1b}', '\u{2028}', '\u{202e}']),
        "{reports:?}"
    );
    assert!(
        !reports
            .lines()
            .any(|line| line.trim_start().starts_with("forged")),
        "{reports}"
    );
}

fn run_zirk(directory: &Path, home: &Path, args: &[&str]) -> std::process::Output {
    TestCommand::new(compiler())
        .args(args)
        .current_dir(directory)
        .env_clear()
        .env("HOME", home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("PATH", std::env::var_os("PATH").expect("toolchain PATH"))
        .env("SHARED_VALUE", "present")
        .output()
        .expect("run zirk")
}

fn expect_success(output: &std::process::Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Publishes `acme.pre` as a `.zpkg` and returns the workspace holding it and
/// an application `app/` whose `main.zrk` is `app_source`.
fn precompiled_package_fixture(
    name: &str,
    requires: &str,
    package_source: &str,
    app_source: &str,
) -> (PathBuf, PathBuf) {
    let root = workspace(name);
    let home = workspace(&format!("{name}_home"));
    std::fs::create_dir_all(root.join("pre/src")).unwrap();
    std::fs::create_dir_all(root.join("app/src")).unwrap();
    std::fs::write(
        root.join("pre/.zkinit"),
        format!("project {{ name: \"acme.pre\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }}\n{requires}"),
    )
    .unwrap();
    std::fs::write(
        root.join("pre/src/package.zrk"),
        format!("package acme.pre;\n{package_source}"),
    )
    .unwrap();
    expect_success(&run_zirk(&root.join("pre"), &home, &["install"]));
    expect_success(&run_zirk(
        &root,
        &home,
        &["package", "create", "pre", "--output", "pre.zpkg"],
    ));
    std::fs::write(
        root.join("app/.zkinit"),
        "project { name: \"precompiled.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { environment.read; }\ndependencies { acme.pre: { from: \"path:../pre.zpkg\"; version: \"^1.0\"; } }\n",
    )
    .unwrap();
    std::fs::write(root.join("app/src/main.zrk"), app_source).unwrap();
    expect_success(&run_zirk(&root.join("app"), &home, &["install"]));
    (root, home)
}

/// Replaces the artifact dependency with one whose compiled module and manifest
/// the caller has edited, as a hand-made artifact could.
fn edit_precompiled_dependency(
    root: &Path,
    home: &Path,
    edit: impl FnOnce(&mut serde_json::Value, &mut String),
) {
    let artifact = zirk_cli::zpkg::decode(&std::fs::read(root.join("pre.zpkg")).unwrap()).unwrap();
    let mut envelope: serde_json::Value =
        serde_json::from_slice(&artifact.entries["portable.ir.json"]).unwrap();
    let mut manifest = String::from_utf8(artifact.entries["manifest.zkinit"].clone()).unwrap();
    edit(&mut envelope, &mut manifest);
    let mut entries = artifact
        .index
        .entries
        .iter()
        .map(|entry| {
            let bytes = artifact.entries[&entry.path].clone();
            (entry.path.clone(), (entry.kind.clone(), bytes))
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    entries.get_mut("portable.ir.json").unwrap().1 = serde_json::to_vec(&envelope).unwrap();
    entries.get_mut("manifest.zkinit").unwrap().1 = manifest.into_bytes();
    let bytes = zirk_cli::zpkg::encode(
        artifact.index.package.clone(),
        artifact.index.version.clone(),
        entries,
    )
    .unwrap();
    std::fs::write(root.join("edited.zpkg"), bytes).unwrap();
    let app = root.join("app/.zkinit");
    let source = std::fs::read_to_string(&app)
        .unwrap()
        .replace("path:../pre.zpkg", "path:../edited.zpkg");
    std::fs::write(&app, source).unwrap();
    expect_success(&run_zirk(&root.join("app"), home, &["install"]));
}

/// The functions raising native failures are named per module, so two
/// precompiled packages and the application may each have their own.
#[test]
fn precompiled_packages_raise_their_own_native_failures() {
    let root = workspace("precompiled_raisers");
    let home = workspace("precompiled_raisers_home");
    for package in ["left", "right"] {
        let source = format!(
            "package acme.{package};\nshare fn {package}_half(by: Int32): Int32 {{ return 10 % by; }}\n"
        );
        std::fs::create_dir_all(root.join(package).join("src")).unwrap();
        std::fs::write(
            root.join(package).join(".zkinit"),
            format!("project {{ name: \"acme.{package}\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }}\n"),
        )
        .unwrap();
        std::fs::write(root.join(package).join("src/package.zrk"), source).unwrap();
        expect_success(&run_zirk(&root.join(package), &home, &["install"]));
        let artifact = format!("{package}.zpkg");
        expect_success(&run_zirk(
            &root,
            &home,
            &["package", "create", package, "--output", &artifact],
        ));
    }
    std::fs::create_dir_all(root.join("app/src")).unwrap();
    std::fs::write(
        root.join("app/.zkinit"),
        "project { name: \"raisers.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.left: { from: \"path:../left.zpkg\"; version: \"^1.0\"; } acme.right: { from: \"path:../right.zpkg\"; version: \"^1.0\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("app/src/main.zrk"),
        "import { left_half } from acme.left;\nimport { right_half } from acme.right;\nimport { stdout } from std.io;\n\
         try { stdout.println(left_half(0)); } catch RuntimeError(e) { stdout.println(e.code()); }\n\
         try { stdout.println(right_half(0)); } catch RuntimeError(e) { stdout.println(e.code()); }\n\
         try { stdout.println(10 % left_half(5)); } catch RuntimeError(e) { stdout.println(e.code()); }\n",
    )
    .unwrap();
    expect_success(&run_zirk(&root.join("app"), &home, &["install"]));
    let output = run_zirk(&root.join("app"), &home, &["run", "."]);
    expect_success(&output);
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "E_DIVISION_BY_ZERO\nE_DIVISION_BY_ZERO\nE_DIVISION_BY_ZERO\n"
    );
}

const PRECOMPILED_READER: &str = "import { Env } from std.environment;\nshare fn probe(): String { return match Env.get(\"SHARED_VALUE\") { Ok(_) => \"allowed\", Error(_) => \"denied\" }; }\n";
const PRECOMPILED_READER_APP: &str =
    "import { probe } from acme.pre;\nimport { stdout } from std.io;\nstdout.println(probe());\n";

fn precompiled_read_with_consent_for(root: &Path, home: &Path, requester: &str) -> String {
    let mut scopes = zirk_runtime_core::permission_grant::PermissionScopes::default();
    scopes.of_mut(requester).environment_read = ["SHARED_VALUE".into()].into();
    seed_exact_test_consent_with_scopes(&root.join("app"), home, scopes);
    let output = run_zirk(&root.join("app"), home, &["run", "."]);
    expect_success(&output);
    normalize(&String::from_utf8_lossy(&output.stdout))
}

#[test]
fn a_precompiled_package_reads_only_with_its_own_consent() {
    let (root, home) = precompiled_package_fixture(
        "precompiled_read",
        "requires { environment.read; }\n",
        PRECOMPILED_READER,
        PRECOMPILED_READER_APP,
    );
    assert_eq!(
        precompiled_read_with_consent_for(&root, &home, "local"),
        "denied\n"
    );
    assert_eq!(
        precompiled_read_with_consent_for(&root, &home, "acme.pre"),
        "allowed\n"
    );

    // Whatever the sidecar says about its own files, the consumer decides.
    edit_precompiled_dependency(&root, &home, |envelope, _| {
        envelope["module"]["source_packages"] =
            serde_json::json!({ "0": "local", "1": "local", "2": "local" });
        envelope["module"]["requester"] = serde_json::json!("local");
    });
    assert_eq!(
        precompiled_read_with_consent_for(&root, &home, "local"),
        "denied\n"
    );
}

#[test]
fn a_precompiled_package_cannot_bring_native_code() {
    let (root, home) = precompiled_package_fixture(
        "precompiled_native",
        "requires { native.call; }\n",
        "extern \"C\" fn _exit(status: Int32): Void;\nshare fn probe(): String { unsafe { commit { _exit(7); } } return \"ran\"; }\n",
        PRECOMPILED_READER_APP,
    );
    let refused = |expected: &str| {
        let output = run_zirk(&root.join("app"), &home, &["run", "."]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert_ne!(output.status.code(), Some(7), "{stderr}");
        assert!(stderr.contains(expected), "{stderr}");
    };
    refused("cannot call native functions from a precompiled package yet");

    edit_precompiled_dependency(&root, &home, |_, manifest| {
        *manifest = manifest.replace("native.call;", "");
    });
    refused("uses native functions without requiring `native.call`");
}

#[test]
fn a_precompiled_package_cannot_declare_the_permission_entry_points() {
    let (root, home) = precompiled_package_fixture(
        "precompiled_entry_points",
        "requires { environment.read; }\n",
        PRECOMPILED_READER,
        PRECOMPILED_READER_APP,
    );
    edit_precompiled_dependency(&root, &home, |envelope, _| {
        envelope["module"]["externs"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "name": "zirk_rt_permission_requester_swap",
                "params": [],
                "return_type": "Void"
            }));
    });
    let output = run_zirk(&root.join("app"), &home, &["run", "."]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("reserved runtime entry point"), "{stderr}");
}

/// An invalid `splice` or `remove_at` position stops like any invalid index,
/// before the list changes.
#[test]
fn collections_structural_positions_are_checked() {
    for (name, call) in [
        ("splice_start", "list.splice(3, 0, [9]);"),
        ("splice_count", "list.splice(1, 2, [9]);"),
        ("remove_at", "list.remove_at(2);"),
    ] {
        let source = format!(
            "import {{ stdout }} from std.io;\nimport {{ List }} from std.collections;\n\
             fn main(): Void {{ mut list: List<Int32> = [1, 2]; {call} stdout.println(\"changed\"); }}\nmain();\n"
        );
        let output = zirk_with_env(&source, name, &[]);
        assert_ne!(output.status, 0, "{name}: {}", output.stdout);
        assert!(!output.stdout.contains("changed"), "{name}");
        assert!(
            output.stderr.contains("index out of bounds"),
            "{name}: {}",
            output.stderr
        );
    }
}

/// Array accesses are checked by the generated code itself: an index past
/// either end stops the program, at any element size, before it is used.
#[test]
fn array_positions_are_checked_at_both_ends() {
    for (name, element, access) in [
        ("read_past", "Int32", "stdout.println(a[2]);"),
        ("read_before", "Int32", "stdout.println(a[-3]);"),
        (
            "write_past",
            "UInt8",
            "a[2] = a[0]; stdout.println(\"changed\");",
        ),
        (
            "write_before",
            "Int64",
            "a[-3] = a[0]; stdout.println(\"changed\");",
        ),
    ] {
        let source = format!(
            "import {{ stdout }} from std.io;\n\
             fn main(): Void {{ inmut a: Array<{element}> = [1, 2]; {access} }}\nmain();\n"
        );
        let output = zirk_with_env(&source, name, &[]);
        assert_ne!(output.status, 0, "{name}: {}", output.stdout);
        assert!(output.stdout.is_empty(), "{name}: {}", output.stdout);
        assert!(
            output.stderr.contains("index out of bounds"),
            "{name}: {}",
            output.stderr
        );
    }
}

/// Runs a project that holds the given network permissions.
fn run_network_fixture(name: &str, permissions: &str, source: String) -> (PathBuf, PathBuf) {
    let project = workspace(name);
    let home = workspace(&format!("{name}_home"));
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.values.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\n{permissions}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();
    seed_exact_test_consent(&project, &home);
    (project, home)
}

/// Makes the program collect at almost every allocation, so a value the
/// collector cannot see is lost at once instead of once in a while.
const COLLECT_ALWAYS: [(&str, &str); 2] = [("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")];

fn run_command((project, home): &(PathBuf, PathBuf)) -> TestCommand {
    let mut command = TestCommand::new(compiler());
    command
        .args(["run", "."])
        .current_dir(project)
        .env("HOME", home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .envs(COLLECT_ALWAYS);
    command
}

fn free_loopback_address() -> std::net::SocketAddr {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

#[test]
fn bundled_std_http_server_reads_parameters_and_cookies_by_name() {
    use std::io::{Read, Write};

    let address = free_loopback_address();
    let source = format!(
        r#"import {{ Cookie, HTTPParameter, HTTPRequest, HTTPResponse, HTTPRouteError, HTTPMethod, HTTPRouteParameters, HTTPRouter, HTTPServer }} from std.http;
import {{ stdout }} from std.io;

fn show(value: HTTPParameter<Int32>): String {{
    return match value {{
        HTTPParameter.Value(number) => "int {{number}}";
        HTTPParameter.Absent => "absent";
        HTTPParameter.Invalid => "invalid";
    }};
}}

fn user(request: HTTPRequest, parameters: HTTPRouteParameters): HTTPResponse {{
    mut id: String = parameters.get("id") ?? "none";
    stdout.println(id);
    mut typed: String = show(parameters.get_int32("id"));
    stdout.println(typed);
    mut missing: String = show(parameters.get_int32("other"));
    stdout.println(missing);
    match request.query_parameters() {{
        Ok(query) => {{
            for tag in query.get_all("tag") {{ stdout.println(tag); }}
            mut present: Boolean = query.contains("empty");
            mut empty: String = query.get("empty") ?? "none";
            stdout.println("{{present}} [{{empty}}]");
            mut page: String = show(query.get_int32("page"));
            stdout.println(page);
        }}
        Error(_) => stdout.println("malformed query");
    }};
    for cookie in request.cookies() {{
        mut name: String = cookie.name();
        mut value: String = cookie.value();
        stdout.println("{{name}}={{value}}");
        stdout.println(cookie.to_string());
    }}
    mut session: String = request.cookie("session") ?? "none";
    stdout.println(session);
    mut response: HTTPResponse = HTTPResponse.from_text(200, "ok");
    match Cookie.create("issued", "server-secret", path: "/", http_only: true) {{
        Ok(cookie) => match response.set_cookie(cookie) {{
            Ok(_) => stdout.println("cookie set");
            Error(_) => stdout.println("cookie refused");
        }};
        Error(_) => stdout.println("invalid cookie");
    }};
    return response;
}}

fn add(router: HTTPRouter, pattern: String): Void {{
    match router.route(HTTPMethod.Get, pattern, user) {{
        Ok(_) => stdout.println("routed");
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn main(): Void {{
    match HTTPServer.bind("tcp://{address}") {{
        Error(error) => stdout.println(error.to_string());
        Ok(listener) => {{
            mut router: HTTPRouter = HTTPRouter();
            add(router, "/users/:id");
            add(router, "/users/:name");
            add(router, "/:kind/new");
            match router.serve_and_close(listener, 2) {{
                Error(error) => stdout.println(error.to_string());
                Ok(_) => stdout.println("served");
            }}
        }}
    }}
}}"#
    );
    let fixture = run_network_fixture(
        "http_server_named_parameters",
        &format!("listen: {{ addresses: [\"{address}\"]; during: runtime; }}"),
        source,
    );
    let child = run_command(&fixture)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the server program");
    let exchange = |request: &str| {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let mut socket = loop {
            match std::net::TcpStream::connect(address) {
                Ok(socket) => break socket,
                Err(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => panic!("could not reach the server: {error}"),
            }
        };
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        socket.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        response
    };
    let first = exchange(&format!(
        "GET /users/42?tag=a&tag=b&empty=&page=x HTTP/1.1\r\nHost: {address}\r\nCookie: session=abc; theme=dark; broken\r\nConnection: close\r\n\r\n"
    ));
    let second = exchange(&format!(
        "GET /users/a%20b?q=%zz HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    ));
    let output = child.wait_with_output().expect("server program");
    let stdout = normalize(&String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        stdout,
        "routed\nDuplicateRoute\nAmbiguousRoute\n\
         42\nint 42\nabsent\na\nb\ntrue []\ninvalid\n\
         session=abc\nCookie(session=<redacted>)\ntheme=dark\nCookie(theme=<redacted>)\nabc\ncookie set\n\
         a b\ninvalid\nabsent\nmalformed query\nnone\ncookie set\n\
         served\n"
    );
    for response in [first, second] {
        assert!(
            response
                .contains("set-cookie: issued=server-secret; Path=/; HttpOnly; SameSite=Lax\r\n"),
            "{response}"
        );
    }
}

#[test]
fn bundled_std_http_client_persists_a_caller_owned_cookie_jar() {
    use std::io::{BufRead, BufReader, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for request in 0..3 {
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let mut reader = BufReader::new(socket);
            let mut cookie = String::from("-");
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if line.to_ascii_lowercase().starts_with("cookie:") {
                    cookie = line[7..].trim().to_owned();
                }
            }
            seen.push(cookie);
            let cookies = if request == 0 {
                "Set-Cookie: kept=yes; Max-Age=3600\r\nSet-Cookie: brief=yes\r\n"
            } else {
                ""
            };
            write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\n{cookies}Content-Length: 2\r\nConnection: close\r\n\r\nok"
            )
            .unwrap();
        }
        seen
    });
    let source = format!(
        r#"import {{ Cookie, CookieJar, HTTPClient, URL }} from std.http;
import {{ stdout }} from std.io;

fn get(client: HTTPClient, url: URL): Void {{
    match client.get_following(url, 1) {{
        Ok(response) => stdout.println(response.status_code());
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn with_jar(jar: CookieJar, url: URL, requests: Int32): Void {{
    match HTTPClient.create(2) {{
        Ok(client) => {{
            match client.attach_cookie_jar(jar) {{
                Ok(_) => stdout.println("attached");
                Error(error) => stdout.println(error.to_string());
            }};
            mut sent: Int32 = 0;
            while sent < requests {{
                get(client, url);
                sent += 1;
            }}
            _ = client.close();
        }}
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn supply(jar: CookieJar, origin: URL, name: String): Void {{
    match Cookie.create(name, "1") {{
        Ok(cookie) => match jar.add(origin, cookie) {{
            Ok(_) => stdout.println("added");
            Error(error) => stdout.println(error.to_string());
        }};
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn restore(document: String, url: URL): Void {{
    match CookieJar.create() {{
        Ok(jar) => {{
            match jar.import_document(document) {{
                Ok(count) => stdout.println("restored {{count}}");
                Error(error) => stdout.println(error.to_string());
            }};
            with_jar(jar, url, 1);
        }}
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn run(jar: CookieJar, url: URL, other: URL): Void {{
    supply(jar, other, "elsewhere");
    supply(jar, url, "mine");
    with_jar(jar, url, 2);
    match jar.export_document() {{
        Ok(document) => restore(document, url);
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn main(): Void {{
    match URL.parse("http://{address}/") {{
        Ok(url) => match URL.parse("https://other.example/") {{
            Ok(other) => match CookieJar.create() {{
                Ok(jar) => run(jar, url, other);
                Error(error) => stdout.println(error.to_string());
            }};
            Error(error) => stdout.println(error.to_string());
        }};
        Error(error) => stdout.println(error.to_string());
    }};
}}"#
    );
    let fixture = run_network_fixture(
        "http_client_caller_cookie_jar",
        &format!("connect: {{ origins: [\"http://{address}\"]; during: runtime; }}"),
        source,
    );
    let output = run_command(&fixture).output().expect("client program");
    let stdout = normalize(&String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        stdout,
        "added\nadded\nattached\n200\n200\nrestored 1\nattached\n200\n"
    );
    // The supplied session cookie, then both received ones, then only the
    // persistent one that the document carried.
    assert_eq!(
        server.join().unwrap(),
        ["mine=1", "mine=1; kept=yes; brief=yes", "kept=yes"]
    );
}

/// Serves one HTTPS request, asking for a client certificate without requiring
/// one, and reports whether the peer presented the expected one.
fn optional_client_auth_server(
    response: String,
) -> (std::net::SocketAddr, std::thread::JoinHandle<bool>) {
    use std::io::{BufRead, BufReader, Write};
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let mut roots = tokio_rustls::rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(
            include_bytes!("../../zirk-runtime/testdata/mtls-client-ca.der").to_vec(),
        ))
        .unwrap();
    let verifier =
        tokio_rustls::rustls::server::WebPkiClientVerifier::builder(std::sync::Arc::new(roots))
            .allow_unauthenticated()
            .build()
            .unwrap();
    let config = tokio_rustls::rustls::ServerConfig::builder()
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![CertificateDer::from(
                include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der").to_vec(),
            )],
            PrivateKeyDer::try_from(
                include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der").to_vec(),
            )
            .unwrap(),
        )
        .unwrap();
    let server = std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(30)))
            .unwrap();
        let tls = tokio_rustls::rustls::StreamOwned::new(
            tokio_rustls::rustls::ServerConnection::new(std::sync::Arc::new(config)).unwrap(),
            socket,
        );
        let mut reader = BufReader::new(tls);
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
        }
        let presented = reader
            .get_ref()
            .conn
            .peer_certificates()
            .is_some_and(|chain| {
                chain[0].as_ref()
                    == include_bytes!("../../zirk-runtime/testdata/mtls-client.der").as_slice()
            });
        reader.get_mut().write_all(response.as_bytes()).unwrap();
        reader.get_mut().conn.send_close_notify();
        let _ = reader.get_mut().flush();
        presented
    });
    (address, server)
}

#[test]
fn bundled_std_http_client_identity_stays_on_its_listed_origin_across_a_redirect() {
    let (unlisted, unlisted_server) = optional_client_auth_server(
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned(),
    );
    let (listed, listed_server) = optional_client_auth_server(format!(
        "HTTP/1.1 302 Found\r\nLocation: https://{unlisted}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    ));
    let der_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let root = der_literal(include_bytes!(
        "../../zirk-runtime/testdata/tls-loopback-root.der"
    ));
    let certificate = der_literal(include_bytes!(
        "../../zirk-runtime/testdata/mtls-client.der"
    ));
    let key = der_literal(include_bytes!(
        "../../zirk-runtime/testdata/mtls-client-key.der"
    ));
    let other_key = der_literal(include_bytes!(
        "../../zirk-runtime/testdata/tls-loopback-key.der"
    ));
    let source = format!(
        r#"import {{ HTTPClient, HTTPClientOptions, HTTPIdentityError, URL }} from std.http;
import {{ stdout }} from std.io;

fn create(chain: Array<Array<Byte>>, key: Array<Byte>, origin: String, roots: Array<Array<Byte>>, options: HTTPClientOptions): Result<HTTPClient, HTTPIdentityError> {{
    mut origins: List<String> = List();
    origins.add(origin);
    return HTTPClient.create_with_identity(chain, key, origins, options, roots);
}}

fn report(created: Result<HTTPClient, HTTPIdentityError>): Void {{
    match created {{
        Ok(_) => stdout.println("accepted");
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn follow(client: HTTPClient, url: URL): Void {{
    match client.get_following(url, 2) {{
        Ok(response) => stdout.println(response.status_code());
        Error(error) => stdout.println(error.to_string());
    }};
    _ = client.close();
}}

fn run(options: HTTPClientOptions, url: URL): Void {{
    mut roots: Array<Array<Byte>> = [[{root}]];
    mut chain: Array<Array<Byte>> = [[{certificate}]];
    mut key: Array<Byte> = [{key}];
    mut other: Array<Byte> = [{other_key}];
    mut garbage: Array<Byte> = [1 as Byte, 2 as Byte];
    mut bad_chain: Array<Array<Byte>> = [[1 as Byte, 2 as Byte]];
    report(create(chain, other, "https://{listed}", roots, options));
    report(create(chain, garbage, "https://{listed}", roots, options));
    report(create(bad_chain, key, "https://{listed}", roots, options));
    report(create(chain, key, "http://{listed}", roots, options));
    report(create(chain, key, "https://{listed}/path", roots, options));
    report(create(chain, key, "https://*.example.com", roots, options));
    match create(chain, key, "https://{listed}", roots, options) {{
        Ok(client) => follow(client, url);
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn main(): Void {{
    match HTTPClientOptions.create() {{
        Ok(options) => match URL.parse("https://{listed}/") {{
            Ok(url) => run(options, url);
            Error(error) => stdout.println(error.to_string());
        }};
        Error(error) => stdout.println(error.to_string());
    }};
}}"#
    );
    let fixture = run_network_fixture(
        "http_client_identity_redirect",
        &format!(
            "connect: {{ origins: [\"https://{listed}\", \"https://{unlisted}\"]; during: runtime; }}"
        ),
        source,
    );
    let output = run_command(&fixture).output().expect("identity program");
    let stdout = normalize(&String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        stdout,
        "KeyMismatch\nInvalidPrivateKey\nInvalidCertificate\nInvalidOrigin\nInvalidOrigin\nInvalidOrigin\n200\n"
    );
    assert!(
        listed_server.join().unwrap(),
        "the listed origin saw no identity"
    );
    assert!(
        !unlisted_server.join().unwrap(),
        "the redirect target received the identity"
    );
}

#[test]
fn bundled_std_http_websocket_uses_the_client_identity() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let mut roots = tokio_rustls::rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(
            include_bytes!("../../zirk-runtime/testdata/mtls-client-ca.der").to_vec(),
        ))
        .unwrap();
    // This server refuses the handshake without a trusted certificate.
    let verifier =
        tokio_rustls::rustls::server::WebPkiClientVerifier::builder(std::sync::Arc::new(roots))
            .build()
            .unwrap();
    let config = tokio_rustls::rustls::ServerConfig::builder()
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![CertificateDer::from(
                include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der").to_vec(),
            )],
            PrivateKeyDer::try_from(
                include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der").to_vec(),
            )
            .unwrap(),
        )
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));
    let server = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                let (socket, _) = tokio::time::timeout(STARTUP_TIMEOUT, listener.accept())
                    .await
                    .expect("no client connected")
                    .unwrap();
                let tls = acceptor.accept(socket).await.unwrap();
                let mut websocket = tokio_tungstenite::accept_async(tls).await.unwrap();
                let message = websocket.next().await.unwrap().unwrap();
                websocket.send(message).await.unwrap();
                while let Some(Ok(_)) = websocket.next().await {}
            });
    });
    let der_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let root = der_literal(include_bytes!(
        "../../zirk-runtime/testdata/tls-loopback-root.der"
    ));
    let certificate = der_literal(include_bytes!(
        "../../zirk-runtime/testdata/mtls-client.der"
    ));
    let key = der_literal(include_bytes!(
        "../../zirk-runtime/testdata/mtls-client-key.der"
    ));
    let source = format!(
        r#"import {{ HTTPClient, HTTPClientOptions, HTTPIdentityError, HTTPWebSocket, HTTPWebSocketMessage, URL }} from std.http;
import {{ stdout }} from std.io;

fn echo(socket: HTTPWebSocket): Void {{
    match socket.send(HTTPWebSocketMessage.Text("over mutual TLS")) {{
        Ok(_) => stdout.println("sent");
        Error(error) => stdout.println(error.to_string());
    }};
    match socket.receive() {{
        Ok(message) => match message {{
            HTTPWebSocketMessage.Text(value) => stdout.println(value);
            _ => stdout.println("unexpected message");
        }};
        Error(error) => stdout.println(error.to_string());
    }};
    _ = socket.close();
}}

fn open(client: HTTPClient, url: URL): Void {{
    mut protocols: List<String> = List();
    match HTTPWebSocket.connect_with_client(client, url, "", protocols) {{
        Ok(socket) => echo(socket);
        Error(error) => stdout.println(error.to_string());
    }};
    _ = client.close();
}}

fn run(options: HTTPClientOptions, url: URL): Void {{
    mut roots: Array<Array<Byte>> = [[{root}]];
    mut chain: Array<Array<Byte>> = [[{certificate}]];
    mut key: Array<Byte> = [{key}];
    mut origins: List<String> = List();
    origins.add("https://{address}");
    match HTTPClient.create_with_identity(chain, key, origins, options, roots) {{
        Ok(client) => open(client, url);
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn main(): Void {{
    match HTTPClientOptions.create() {{
        Ok(options) => match URL.parse("https://{address}/socket") {{
            Ok(url) => run(options, url);
            Error(error) => stdout.println(error.to_string());
        }};
        Error(error) => stdout.println(error.to_string());
    }};
}}"#
    );
    let fixture = run_network_fixture(
        "http_websocket_client_identity",
        &format!("connect: {{ origins: [\"https://{address}\"]; during: runtime; }}"),
        source,
    );
    let output = run_command(&fixture).output().expect("websocket program");
    let stdout = normalize(&String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout, "sent\nover mutual TLS\n");
    server.join().unwrap();
}

/// Answers one request per connection with what `reply` chooses for the path
/// and the number of earlier requests for it. Returns each path with the time
/// it arrived, once `requests` of them were served.
fn scripted_http_server(
    requests: usize,
    reply: impl Fn(&str, usize) -> (u16, &'static str) + Send + 'static,
) -> (
    std::net::SocketAddr,
    std::thread::JoinHandle<Vec<(String, std::time::Instant)>>,
) {
    use std::io::{BufRead, BufReader, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let mut seen: Vec<(String, std::time::Instant)> = Vec::new();
        for _ in 0..requests {
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(30)))
                .unwrap();
            let mut reader = BufReader::new(socket);
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            let target = first.split(' ').nth(1).unwrap().to_owned();
            let earlier = seen.iter().filter(|(path, _)| *path == target).count();
            seen.push((target.clone(), std::time::Instant::now()));
            let (status, fields) = reply(&target, earlier);
            write!(
                reader.get_mut(),
                "HTTP/1.1 {status} Status\r\n{fields}Content-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
        }
        seen
    });
    (address, server)
}

#[test]
fn bundled_std_http_responses_report_their_final_url_and_redacted_hops() {
    let (address, server) = scripted_http_server(4, |path, _| match path {
        "/start" => (302, "Location: /middle?token=secret#fragment\r\n"),
        "/middle?token=secret" => (307, "Location: /end?key=hidden\r\n"),
        _ => (200, ""),
    });
    let source = format!(
        r#"import {{ HTTPClient, HTTPResponse, HTTPError, URL }} from std.http;
import {{ stdout }} from std.io;

fn show(received: Result<HTTPResponse, HTTPError>): Void {{
    match received {{
        Ok(response) => {{
            stdout.println(response.status_code());
            mut last: URL? = response.final_url();
            match URL.parse("http://unused.test/") {{
                Ok(unused) => {{
                    mut shown: URL = last ?? unused;
                    mut text: String = shown.as_string();
                    stdout.println(text);
                }}
                Error(error) => stdout.println(error.to_string());
            }};
            for hop in response.redirects() {{
                stdout.println(hop.to_string());
                mut status: Int32 = hop.status();
                mut method: String = hop.method();
                stdout.println("{{method}} {{status}}");
            }}
            stdout.println(response.trace_json());
        }}
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn run(client: HTTPClient, url: URL): Void {{
    show(client.get_following(url, 5));
    show(client.get_following(url, 0));
    _ = client.close();
    mut built: HTTPResponse = HTTPResponse.from_text(200, "local");
    stdout.println(built.trace_json());
}}

fn main(): Void {{
    match URL.parse("http://{address}/start") {{
        Ok(url) => match HTTPClient.create(1) {{
            Ok(client) => run(client, url);
            Error(error) => stdout.println(error.to_string());
        }};
        Error(error) => stdout.println(error.to_string());
    }};
}}"#
    );
    let fixture = run_network_fixture(
        "http_response_final_url",
        &format!("connect: {{ origins: [\"http://{address}\"]; during: runtime; }}"),
        source,
    );
    let output = run_command(&fixture).output().expect("redirect program");
    let stdout = normalize(&String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let base = format!("http://{address}");
    assert_eq!(
        stdout,
        format!(
            "200\n{base}/end?key=hidden\n\
             GET 302 {base}/middle?redacted\nGET 302\n\
             GET 307 {base}/end?redacted\nGET 307\n\
             {{\"url\":\"{base}/end?redacted\",\"redirects\":[\
             {{\"method\":\"GET\",\"status\":302,\"destination\":\"{base}/middle?redacted\"}},\
             {{\"method\":\"GET\",\"status\":307,\"destination\":\"{base}/end?redacted\"}}]}}\n\
             RedirectLimit\n\
             {{\"url\":\"\",\"redirects\":[]}}\n"
        )
    );
    assert_eq!(server.join().unwrap().len(), 4);
}

#[test]
fn bundled_std_http_client_retries_only_under_a_policy() {
    let (address, server) = scripted_http_server(6, |path, earlier| match path {
        "/flaky" if earlier == 0 => (503, "Retry-After: 1\r\n"),
        "/flaky" => (200, ""),
        "/slow" => (503, "Retry-After: 30\r\n"),
        _ => (503, ""),
    });
    let source = format!(
        r#"import {{ HTTPClient, HTTPError, HTTPHeaders, HTTPMethod, HTTPResponse, HTTPRetryPolicy, URL }} from std.http;
import {{ stdout }} from std.io;

fn report(received: Result<HTTPResponse, HTTPError>): Void {{
    match received {{
        Ok(response) => stdout.println(response.status_code());
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn send(client: HTTPClient, method: HTTPMethod, path: String, policy: HTTPRetryPolicy): Void {{
    mut body: Array<Byte> = Array(0);
    match URL.parse("http://{address}{{path}}") {{
        Ok(url) => report(client.request_with_retry_policy(method, url, body, HTTPHeaders.create(), policy));
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn plain(client: HTTPClient): Void {{
    mut body: Array<Byte> = Array(0);
    match URL.parse("http://{address}/busy") {{
        Ok(url) => report(client.request(HTTPMethod.Get, url, body, HTTPHeaders.create()));
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn invalid(attempts: Int32, initial: UInt64, maximum: UInt64, status: Int32): Void {{
    mut statuses: List<Int32> = List();
    statuses.add(status);
    match HTTPRetryPolicy.create(statuses, attempts, initial, maximum) {{
        Ok(_) => stdout.println("accepted");
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn cancel_later(job: Job<Void>): Boolean {{
    Timer.sleep(500ms);
    job.cancel();
    return true;
}}

// The job owns its client, so nothing crosses the task boundary.
fn wait_long(): Void {{
    mut statuses: List<Int32> = List();
    statuses.add(503);
    match HTTPRetryPolicy.create(statuses, 2, 10, 60000) {{
        Ok(patient) => match HTTPClient.create(1) {{
            Ok(own) => send(own, HTTPMethod.Get, "/slow", patient);
            Error(error) => stdout.println(error.to_string());
        }};
        Error(error) => stdout.println(error.to_string());
    }};
}}

fn run(client: HTTPClient, policy: HTTPRetryPolicy): Void {{
    send(client, HTTPMethod.Post, "/flaky", policy);
    send(client, HTTPMethod.Get, "/flaky", policy);
    plain(client);
    send(client, HTTPMethod.Get, "/busy", policy);
    concurrent {{
        inmut job = spawn {{
            wait_long();
        }};
        inmut cancelled: Boolean = cancel_later(job);
        _ = job;
    }}
    stdout.println("cancelled");
}}

fn main(): Void {{
    invalid(0, 100, 200, 503);
    invalid(11, 100, 200, 503);
    invalid(2, 0, 200, 503);
    invalid(2, 300, 200, 503);
    invalid(2, 100, 60001, 503);
    invalid(2, 100, 200, 200);
    mut statuses: List<Int32> = List();
    statuses.add(503);
    match HTTPRetryPolicy.create(statuses, 2, 10, 2000) {{
        Ok(policy) => match HTTPClient.create(1) {{
            Ok(client) => run(client, policy);
            Error(error) => stdout.println(error.to_string());
        }};
        Error(error) => stdout.println(error.to_string());
    }};
}}"#
    );
    let fixture = run_network_fixture(
        "http_client_retry_policy",
        &format!("connect: {{ origins: [\"http://{address}\"]; during: runtime; }}"),
        source,
    );
    let started = std::time::Instant::now();
    let output = run_command(&fixture).output().expect("retry program");
    let elapsed = started.elapsed();
    let stdout = normalize(&String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        stdout,
        "InvalidArgument\nInvalidArgument\nInvalidArgument\nInvalidArgument\nInvalidArgument\nInvalidArgument\n\
         UnsupportedMethod\n200\n503\n503\ncancelled\n"
    );
    let seen = server.join().unwrap();
    let paths: Vec<&str> = seen.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        paths,
        ["/flaky", "/flaky", "/busy", "/busy", "/busy", "/slow"]
    );
    assert!(
        seen[1].1 - seen[0].1 >= std::time::Duration::from_secs(1),
        "Retry-After was not honored"
    );
    // The cancelled wait was 30 seconds; compiling takes far less.
    assert!(elapsed < std::time::Duration::from_secs(28), "{elapsed:?}");
}

/// Runs a `std.net` program against the given consent and returns its output.
#[cfg(unix)]
fn run_net_program(
    name: &str,
    scopes: zirk_runtime_core::permission_grant::ResourceScopes,
    source: &str,
) -> (String, String) {
    let project = workspace(name);
    let home = workspace(&format!("{name}_home"));
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"{}.fixture\"\nkind application\nentry \"src/main.zrk\"\n",
            name.replace('_', ".")
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();
    // Migrates the fixture manifest; the second record holds the real grant.
    seed_exact_test_consent(&project, &home);
    seed_exact_test_consent_with_scopes(&project, &home, application_scopes(scopes));
    let run = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .envs(COLLECT_ALWAYS)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .expect("run std.net program");
    let stderr = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {stderr}",
        String::from_utf8_lossy(&run.stdout)
    );
    (normalize(&String::from_utf8_lossy(&run.stdout)), stderr)
}

#[cfg(unix)]
#[test]
fn bundled_std_net_timeouts_keep_the_stream_usable() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // Answer only after the client's short read gave up.
        let mut ready = [0; 1];
        std::io::Read::read_exact(&mut stream, &mut ready).unwrap();
        std::io::Write::write_all(&mut stream, b"pong").unwrap();
        // Never read the large write, so it runs out of time.
        std::thread::sleep(std::time::Duration::from_secs(3));
    });
    let (stdout, _) = run_net_program(
        "std_net_timeouts",
        zirk_runtime_core::permission_grant::ResourceScopes {
            network_connect: [format!("tcp://127.0.0.1:{}", address.port())].into(),
            ..Default::default()
        },
        &format!(
            r#"import {{ TCPError, TCPReadResult, TCPStream }} from std.net::tcp;
import {{ NetworkOptionError, TCPOptions }} from std.net::options;
import {{ stdout }} from std.io;

fn invalid(): Void {{
    match TCPOptions.create(read_timeout: 0ms) {{
        Ok(_) => stdout.println("accepted");
        Error(error) => stdout.println(error);
    }};
}}

// Writes until the peer stops taking data.
fn fill(stream: TCPStream, large: Array<Byte>): Void {{
    mut rounds = 0;
    mut failed = false;
    while !failed && rounds < 64 {{
        rounds = rounds + 1;
        match stream.write_all(large) {{
            Ok(_) => {{ }}
            Error(error) => {{
                failed = true;
                stdout.println(error);
                stdout.println(stream.accepted_bytes() < (1048576 as UInt64));
            }}
        }}
    }}
}}

fn exchange(options: TCPOptions): Void {{
    match TCPStream.connect_with_options("tcp://127.0.0.1:{port}", options) with stream {{
        Ok(stream) => {{
            match stream.read(4 as UInt64) {{
                TCPReadResult.Error(error) => stdout.println(error);
                _ => stdout.println("unexpected");
            }}
            mut ready = [0x21 as UInt8];
            match stream.write_all(ready) {{ Ok(_) => {{ }} Error(_) => stdout.println("write failed"); }}
            match TCPOptions.create(read_timeout: 5s) {{
                Ok(longer) => match stream.configure(longer) {{
                    Ok(_) => stdout.println("configured");
                    Error(error) => stdout.println(error);
                }};
                Error(error) => stdout.println(error);
            }}
            match stream.read(4 as UInt64) {{
                TCPReadResult.Value(bytes) => stdout.println(bytes.length);
                _ => stdout.println("no data");
            }}
            mut large: Array<Byte> = Array(1048576);
            fill(stream, large);
        }}
        Error(error) => stdout.println(error);
    }}
}}

fn main(): Void {{
    invalid();
    match TCPOptions.create(
        connect_timeout: 5s,
        read_timeout: 100ms,
        write_timeout: 500ms,
        no_delay: true,
        keepalive: 30s,
        send_buffer: 65536 as UInt32,
        receive_buffer: 65536 as UInt32,
    ) {{
        Ok(options) => exchange(options);
        Error(error) => stdout.println(error);
    }}
}}
"#,
            port = address.port()
        ),
    );
    assert_eq!(
        stdout,
        "InvalidTimeout\nTimeout\nconfigured\n4\nTimeout\ntrue\n"
    );
    server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn bundled_std_net_reports_the_platform_cause_without_names() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (stdout, _) = run_net_program(
        "std_net_cause",
        zirk_runtime_core::permission_grant::ResourceScopes {
            network_connect: [format!("tcp://127.0.0.1:{closed}")].into(),
            ..Default::default()
        },
        &format!(
            r#"import {{ Net }} from std.net;
import {{ stdout }} from std.io;

fn report(): Void {{
    match Net.NetworkCause.last() {{
        null => stdout.println("no cause");
        cause => {{
            stdout.println(cause.category());
            stdout.println(cause.os_code() != 0);
            stdout.println(cause.message());
        }}
    }};
}}

fn show(error: Net.TCPResourceError): Void {{
    match error.cause() {{
        null => stdout.println("no cause");
        cause => stdout.println(cause.message());
    }};
}}

fn main(): Void {{
    report();
    match Net.TCPStream.connect("tcp://127.0.0.1:{closed}") {{
        Ok(_) => stdout.println("connected");
        Error(error) => stdout.println(error);
    }};
    report();
    // An error keeps the cause it was made with.
    inmut held = Net.TCPResourceError(Net.TCPError.Io);
    match Net.IPAddress.parse("127.0.0.1") {{
        Ok(_) => report();
        Error(error) => stdout.println(error);
    }};
    show(held);
    show(Net.TCPResourceError(Net.TCPError.Io));
}}
"#
        ),
    );
    assert_eq!(
        stdout,
        "no cause\nIo\nconnection_refused\ntrue\nconnection_refused\nno cause\nconnection_refused\nno cause\n"
    );
}

// Only the connection is checked: some hosts answer a link-local handshake on
// the loopback interface without ever delivering it to the listener.
#[cfg(target_os = "macos")]
const LOOPBACK_INTERFACE: &str = "lo0";

#[cfg(target_os = "macos")]
#[test]
fn bundled_std_net_connects_through_an_approved_ipv6_scope_only() {
    let index = unsafe { libc::if_nametoindex(c"lo0".as_ptr()) };
    let listener = std::net::TcpListener::bind(std::net::SocketAddrV6::new(
        "fe80::1".parse().unwrap(),
        0,
        0,
        index,
    ))
    .unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stdout, stderr) = run_net_program(
        "std_net_scope",
        zirk_runtime_core::permission_grant::ResourceScopes {
            network_connect: [format!("tcp://[fe80::1%{LOOPBACK_INTERFACE}]:{port}")].into(),
            ..Default::default()
        },
        &format!(
            r#"import {{ ScopedIPv6Address, Port }} from std.net::address;
import {{ TCPStream }} from std.net::tcp;
import {{ stdout }} from std.io;

fn connect(text: String): Void {{
    match ScopedIPv6Address.parse(text) {{
        Ok(address) => match TCPStream.connect_scoped(address, Port({port} as UInt16)) {{
            Ok(stream) => stdout.println("connected");
            Error(error) => stdout.println(error);
        }};
        Error(error) => stdout.println(error);
    }};
}}

fn main(): Void {{
    connect("fe80::1%lo0");
    connect("fe80::1%en0");
    match TCPStream.connect("tcp://[fe80::1]:{port}") {{
        Ok(_) => stdout.println("connected");
        Error(error) => stdout.println(error);
    }};
}}
"#
        ),
    );
    assert_eq!(
        stdout, "connected\nPermissionDenied\nPermissionDenied\n",
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn bundled_std_net_udp_broadcast_needs_the_option_and_datagrams_are_not_cut() {
    let server = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    server
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    let address = server.local_addr().unwrap();
    let server_thread = std::thread::spawn(move || {
        let mut request = [0; 8];
        let (_, sender) = server.recv_from(&mut request).unwrap();
        server.send_to(&[7; 100], sender).unwrap();
        server.send_to(b"ok", sender).unwrap();
    });
    let local = std::net::UdpSocket::bind("0.0.0.0:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (stdout, stderr) = run_net_program(
        "std_net_udp_options",
        zirk_runtime_core::permission_grant::ResourceScopes {
            network_udp_destinations: [
                format!("udp://127.0.0.1:{}", address.port()),
                "udp://255.255.255.255:9".into(),
            ]
            .into(),
            network_udp_listen: [format!("0.0.0.0:{local}")].into(),
            network_udp_broadcast_destinations: ["udp://255.255.255.255:9".into()].into(),
            network_udp_multicast_groups: ["239.1.2.3".into()].into(),
            ..Default::default()
        },
        &format!(
            r#"import {{ IPAddress }} from std.net::address;
import {{ UDPError, UDPSocket }} from std.net::udp;
import {{ UDPOptions }} from std.net::options;
import {{ stdout }} from std.io;

fn expect_nothing(socket: UDPSocket): Void {{
    match socket.receive(10 as UInt64) {{
        Ok(_) => stdout.println("unexpected");
        Error(error) => stdout.println(error);
    }}
}}

fn client(): Void {{
    match UDPSocket.connect("udp://127.0.0.1:{port}") with socket {{
        Ok(socket) => {{
            mut ping = [0x70 as UInt8];
            match socket.send(ping) {{ Ok(_) => {{ }} Error(error) => stdout.println(error); }}
            match socket.receive(10 as UInt64) {{
                Ok(_) => stdout.println("cut");
                Error(error) => {{
                    stdout.println(error);
                    stdout.println(socket.required_size());
                }}
            }}
            match socket.receive(10 as UInt64) {{
                Ok(datagram) => stdout.println(datagram.bytes().length);
                Error(error) => stdout.println(error);
            }}
            match UDPOptions.create(read_timeout: 100ms) {{
                Ok(options) => match socket.configure(options) {{
                    Ok(_) => expect_nothing(socket);
                    Error(error) => stdout.println(error);
                }};
                Error(error) => stdout.println(error);
            }}
        }}
        Error(error) => stdout.println(error);
    }}
}}

fn group(socket: UDPSocket, text: String): Void {{
    match IPAddress.parse(text) {{
        Ok(address) => {{
            match socket.join_multicast(text) {{ Ok(_) => stdout.println("joined"); Error(error) => stdout.println(error); }}
            match socket.join_multicast_on(address, "no-such-interface") {{ Ok(_) => stdout.println("joined"); Error(error) => stdout.println(error); }}
        }}
        Error(error) => stdout.println(error);
    }}
}}

fn broadcast(): Void {{
    match UDPSocket.bind("udp://0.0.0.0:{local}") with socket {{
        Ok(socket) => {{
            mut ping = [0x70 as UInt8];
            match socket.send_broadcast(ping, "udp://255.255.255.255:9") {{
                Ok(_) => stdout.println("sent");
                Error(error) => stdout.println(error);
            }}
            group(socket, "239.1.2.3");
            group(socket, "239.9.9.9");
        }}
        Error(error) => stdout.println(error);
    }}
}}

// With the option on, the send reaches the host, whose routing decides it.
fn enabled(options: UDPOptions): Void {{
    match UDPSocket.bind_with_options("udp://0.0.0.0:{local}", options) with socket {{
        Ok(socket) => {{
            mut ping = [0x70 as UInt8];
            match socket.send_broadcast(ping, "udp://255.255.255.255:9") {{
                Ok(_) => stdout.println("allowed");
                Error(error) => match error {{
                    UDPError.AddressNotAllowed => stdout.println("refused");
                    UDPError.PermissionDenied => stdout.println("refused");
                    _ => stdout.println("allowed");
                }};
            }}
        }}
        Error(error) => stdout.println(error);
    }}
}}

fn main(): Void {{
    client();
    broadcast();
    match UDPOptions.create(broadcast: true, multicast_hops: 2 as UInt8) {{
        Ok(options) => enabled(options);
        Error(error) => stdout.println(error);
    }}
}}
"#,
            port = address.port()
        ),
    );
    assert_eq!(
        stdout,
        "BufferLimitExceeded\n100\n2\nTimeout\nAddressNotAllowed\njoined\nPermissionDenied\n\
         UDPResourceError(reason: PermissionDenied)\nPermissionDenied\nallowed\n",
        "{stderr}"
    );
    server_thread.join().unwrap();
}

#[cfg(unix)]
#[test]
fn bundled_std_net_listener_local_and_tls_options_apply() {
    // Accepts TCP and then stays silent, so only the handshake can time out.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let tls_port = silent.local_addr().unwrap().port();
    let tcp_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let socket = std::env::temp_dir().join(format!("zirk-options-{tcp_port}.sock"));
    let _ = std::fs::remove_file(&socket);
    let server = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let endpoint = format!("unix://{}", socket.display());
    let (stdout, stderr) = run_net_program(
        "std_net_more_options",
        zirk_runtime_core::permission_grant::ResourceScopes {
            network_connect: [format!("https://127.0.0.1:{tls_port}")].into(),
            network_listen: [format!("127.0.0.1:{tcp_port}")].into(),
            network_local_connect: [endpoint.clone()].into(),
            ..Default::default()
        },
        &format!(
            r#"import {{ TCPListener }} from std.net::tcp;
import {{ TLSStream }} from std.net::tls;
import {{ LocalReadResult, LocalStream }} from std.net::local;
import {{ LocalOptions, TCPListenerOptions, TLSOptions }} from std.net::options;
import {{ stdout }} from std.io;

fn listen(options: TCPListenerOptions): Void {{
    match TCPListener.bind_with_options("tcp://127.0.0.1:{tcp_port}", options) {{
        Ok(listener) => stdout.println("listening");
        Error(error) => stdout.println(error);
    }};
}}

fn handshake(options: TLSOptions): Void {{
    match TLSStream.connect_with_socket_options("https://127.0.0.1:{tls_port}", options) {{
        Ok(_) => stdout.println("connected");
        Error(error) => stdout.println(error);
    }};
}}

// Writes to a peer that never reads.
fn fill(stream: LocalStream, large: Array<Byte>): Void {{
    mut rounds = 0;
    mut failed = false;
    while !failed && rounds < 64 {{
        rounds = rounds + 1;
        match stream.write_all(large) {{
            Ok(_) => {{ }}
            Error(error) => {{
                failed = true;
                stdout.println(error);
                stdout.println(stream.accepted_bytes() < (1048576 as UInt64));
            }}
        }}
    }}
}}

fn local(options: LocalOptions): Void {{
    match LocalStream.connect_with_options("{endpoint}", options) with stream {{
        Ok(stream) => {{
            match stream.read(4 as UInt64) {{
                LocalReadResult.Error(error) => stdout.println(error);
                _ => stdout.println("unexpected");
            }}
            mut large: Array<Byte> = Array(1048576);
            fill(stream, large);
        }}
        Error(error) => stdout.println(error);
    }}
}}

fn main(): Void {{
    match TCPListenerOptions.create(
        backlog: 4 as UInt32,
        reuse_address: true,
        send_buffer: 65536 as UInt32,
        receive_buffer: 65536 as UInt32,
    ) {{
        Ok(options) => listen(options);
        Error(error) => stdout.println(error);
    }}
    match TLSOptions.create(connect_timeout: 5s, handshake_timeout: 200ms) {{
        Ok(options) => handshake(options);
        Error(error) => stdout.println(error);
    }}
    match LocalOptions.create(connect_timeout: 5s, read_timeout: 100ms, write_timeout: 1s) {{
        Ok(options) => local(options);
        Error(error) => stdout.println(error);
    }}
}}
"#
        ),
    );
    let _ = std::fs::remove_file(&socket);
    assert_eq!(
        stdout, "listening\nTimeout\nTimeout\nTimeout\ntrue\n",
        "{stderr}"
    );
    drop(server);
}

#[test]
fn collection_count_follows_allocated_memory_with_a_large_live_set() {
    let source = "import { stdout } from std.io;\n\
        class Node { next: Node?; value: Int32; construct(next: Node?, value: Int32) { this.next = next; this.value = value; } }\n\
        class Churn { value: Int32; construct(value: Int32) { this.value = value; } }\n\
        fn main(): Void {\n\
            mut head: Node = Node(null, -1);\n\
            mut i = 0;\n\
            while i < 30000 { head = Node(head, i); i = i + 1; }\n\
            i = 0;\n\
            while i < 3000 { mut discarded = Churn(i); i = i + 1; }\n\
            stdout.println(head.value);\n\
        }";

    let output = zirk_with_env(source, "gc_collection_count", &[("ZIRK_GC_TRACE", "1")]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "29999\n");
    let collections = output.stderr.matches("[zirk-gc] collection").count();
    assert!(
        (1..50).contains(&collections),
        "expected a number of collections proportional to allocated memory, got {collections}"
    );
}

#[test]
fn map_operations_in_a_long_loop_use_bounded_stack_in_the_root_and_in_a_task() {
    let source = r#"import { stdout } from std.io;
fn churn(): Int32 {
    mut values: Map<Int32, Int32> = Map();
    mut total = 0;
    mut i = 0;
    while i < 1000000 {
        values.set(i % 64, i);
        total = total + (values.get(i % 64) ?? 0) - i + 1;
        i = i + 1;
    }
    return total;
}
fn main(): Void {
    stdout.println(churn());
    concurrent {
        inmut in_task: Int32 = churn();
    }
    stdout.println(in_task);
}
"#;
    let output = zirk_with_env(source, "map_loop_bounded_stack", &[]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "1000000\n1000000\n");
}

#[test]
fn program_declarations_may_share_a_name_with_unimported_library_declarations() {
    let source = r#"import { stdout } from std.io;
import { HTTPResponse } from std.http;
import { TimeZone } from std.time;
class Clock {
    construct() { }
}
class HTTPHeaders {
    construct() { }
    hour(): Int32 { return 8; }
}
enum HTTPStatus { Ready, Done }
contract HTTPJsonParsable { label(): String; }
class Tag implements HTTPJsonParsable {
    construct() { }
    label(): String { return "tag"; }
}
type HTTPStreamResponse = Int32;
fn decode_json(value: HTTPStreamResponse): String {
    return "decoded {value}";
}
fn status_text(status: HTTPStatus): String {
    return match status { HTTPStatus.Ready => "ready"; HTTPStatus.Done => "done"; };
}
fn main(): Void {
    stdout.println(HTTPHeaders().hour().to_string());
    stdout.println(status_text(HTTPStatus.Done));
    stdout.println(Tag().label());
    stdout.println("{decode_json(7)}");
    inmut bytes: Array<Byte> = [1, 2, 3];
    match HTTPResponse.try_from_bytes(200, bytes) {
        Ok(response) => match response.bytes() {
            Ok(body) => stdout.println(body.length.to_string());
            Error(_) => stdout.println("no body");
        };
        Error(_) => stdout.println("no response");
    };
}
main();
"#;
    let output = zirk_with_env(source, "isolated_library_names", &[]);

    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "8\ndone\ntag\ndecoded 7\n3\n");
}

#[test]
fn an_imported_library_declaration_still_conflicts_with_a_program_declaration() {
    let source = "import { HTTPHeaders } from std.http;\n\
        class HTTPHeaders { construct() { } }\n";
    let output = zirk_with_env(source, "imported_library_name_conflict", &[]);

    assert_ne!(output.status, 0);
    assert!(
        output.stderr.contains("E0421"),
        "stderr:\n{}",
        output.stderr
    );
}

// Nothing is sent to a resolver, or to a destination, without consent for both
// the name and the resolver's own server.
#[cfg(unix)]
#[test]
fn bundled_std_net_dns_needs_consent_for_the_name_and_for_the_resolver() {
    let resolver = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    resolver.set_nonblocking(true).unwrap();
    let port = resolver.local_addr().unwrap().port();
    let (stdout, _) = run_net_program(
        "std_net_dns_consent",
        zirk_runtime_core::permission_grant::ResourceScopes {
            network_connect: [
                "dns://allowed.test".to_owned(),
                "tcp://allowed.test:80".to_owned(),
            ]
            .into(),
            ..Default::default()
        },
        &format!(
            r#"import {{ DNSResolver, DNSSECPolicy }} from std.net::dns;
import {{ SocketAddress, IPAddress }} from std.net::address;
import {{ TCPStream }} from std.net::tcp;
import {{ HTTPClient }} from std.http;
import {{ stdout }} from std.io;

fn ask(resolver: DNSResolver, name: String): Void {{
    match resolver.query_a(name) {{
        Ok(_) => stdout.println("answered");
        Error(error) => stdout.println(error);
    }};
}}

fn run(address: IPAddress): Void {{
    match DNSResolver.over_tls(SocketAddress(address, {port} as UInt16), "resolver.test") {{
        Error(error) => stdout.println(error);
        Ok(resolver) => {{
            ask(resolver, "blocked.test");
            ask(resolver, "allowed.test");
            ask(resolver.with_dnssec(DNSSECPolicy.Require), "allowed.test");
            match TCPStream.connect_with_resolver("tcp://allowed.test:80", resolver) {{
                Ok(_) => stdout.println("connected");
                Error(error) => stdout.println(error);
            }};
            match HTTPClient.create() {{
                Ok(client) => match client.use_resolver(resolver) {{
                    Ok(_) => stdout.println("chosen");
                    Error(error) => stdout.println(error);
                }};
                Error(error) => stdout.println(error);
            }};
        }}
    }};
}}

fn main(): Void {{
    match IPAddress.parse("127.0.0.1") {{
        Ok(address) => run(address);
        Error(error) => stdout.println(error);
    }};
}}
"#
        ),
    );
    assert_eq!(
        stdout,
        "PermissionDenied\nPermissionDenied\nPermissionDenied\nPermissionDenied\nchosen\n"
    );
    assert!(resolver.accept().is_err(), "nothing reached the resolver");
}

#[cfg(unix)]
#[test]
fn bundled_std_net_an_unreachable_encrypted_resolver_has_no_fallback() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (stdout, _) = run_net_program(
        "std_net_dns_unreachable",
        zirk_runtime_core::permission_grant::ResourceScopes {
            network_connect: [
                "dns://allowed.test".to_owned(),
                format!("tls://127.0.0.1:{closed}"),
                format!("https://127.0.0.1:{closed}"),
            ]
            .into(),
            ..Default::default()
        },
        &format!(
            r#"import {{ DNSResolver }} from std.net::dns;
import {{ SocketAddress, IPAddress }} from std.net::address;
import {{ stdout }} from std.io;

fn ask(resolver: DNSResolver): Void {{
    match resolver.query_a("allowed.test") {{
        Ok(_) => stdout.println("answered");
        Error(error) => stdout.println(error);
    }};
}}

fn run(address: IPAddress): Void {{
    inmut server = SocketAddress(address, {closed} as UInt16);
    match DNSResolver.over_tls(server, "resolver.test") {{
        Ok(resolver) => ask(resolver);
        Error(error) => stdout.println(error);
    }};
    match DNSResolver.over_https(server, "resolver.test") {{
        Ok(resolver) => ask(resolver);
        Error(error) => stdout.println(error);
    }};
}}

fn main(): Void {{
    match IPAddress.parse("127.0.0.1") {{
        Ok(address) => run(address);
        Error(error) => stdout.println(error);
    }};
}}
"#
        ),
    );
    assert_eq!(stdout, "Unreachable\nUnreachable\n");
}

#[cfg(unix)]
#[test]
fn bundled_std_net_tls_configuration_keeps_its_sessions_to_itself() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let origin = format!("https://127.0.0.1:{port}");
    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let config = std::sync::Arc::new(
        tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                    certificate.to_vec(),
                )],
                tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(private_key.to_vec())
                    .unwrap(),
            )
            .unwrap(),
    );
    std::thread::spawn(move || {
        while let Ok((socket, _)) = listener.accept() {
            let connection = tokio_rustls::rustls::ServerConnection::new(config.clone()).unwrap();
            let mut tls = tokio_rustls::rustls::StreamOwned::new(connection, socket);
            let mut request = [0; 4];
            // A client that refuses the certificate ends the handshake here.
            if std::io::Read::read_exact(&mut tls, &mut request).is_ok() {
                let _ = std::io::Write::write_all(&mut tls, b"pong");
                tls.conn.send_close_notify();
                let _ = tls.conn.complete_io(&mut tls.sock);
            }
        }
    });
    let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der")
        .iter()
        .map(|byte| format!("{byte} as Byte"))
        .collect::<Vec<_>>()
        .join(", ");
    let (stdout, _) = run_net_program(
        "std_net_tls_configuration",
        zirk_runtime_core::permission_grant::ResourceScopes {
            network_connect: [origin.clone()].into(),
            ..Default::default()
        },
        &format!(
            r#"import {{ TLSConfiguration, TLSStream }} from std.net::tls;
import {{ stdout }} from std.io;

fn use_once(configuration: TLSConfiguration): Void {{
    match TLSStream.connect_with_configuration("{origin}", configuration) {{
        Error(error) => stdout.println(error);
        Ok(stream) => {{
            mut request: Array<Byte> = [112 as Byte, 105 as Byte, 110 as Byte, 103 as Byte];
            _ = stream.write_all(request);
            _ = stream.read(4);
            stdout.println(stream.resumed());
        }}
    }};
}}

fn twice(configuration: TLSConfiguration): Void {{
    use_once(configuration);
    use_once(configuration);
}}

fn main(): Void {{
    mut roots: Array<Array<Byte>> = [[{root}]];
    match TLSConfiguration.create(roots: roots, resumption: true) {{
        Ok(configuration) => {{
            stdout.println(configuration);
            twice(configuration);
        }}
        Error(error) => stdout.println(error);
    }};
    match TLSConfiguration.create(roots: roots, resumption: true) {{
        Ok(configuration) => use_once(configuration);
        Error(error) => stdout.println(error);
    }};
    match TLSConfiguration.create(roots: roots) {{
        Ok(configuration) => twice(configuration);
        Error(error) => stdout.println(error);
    }};
    // The name given is the one verified.
    match TLSConfiguration.create(roots: roots, server_name: "other.test") {{
        Ok(configuration) => use_once(configuration);
        Error(error) => stdout.println(error);
    }};
    match TLSConfiguration.create(server_name: "not a name") {{
        Ok(_) => stdout.println("accepted");
        Error(error) => stdout.println(error);
    }};
    match TLSConfiguration.create(certificate_chain: roots) {{
        Ok(_) => stdout.println("accepted");
        Error(error) => stdout.println(error);
    }};
}}
"#
        ),
    );
    assert_eq!(
        stdout,
        "TLSConfiguration(<redacted>)\nfalse\ntrue\nfalse\nfalse\nfalse\nTlsHandshake\nInvalidServerName\nInvalidConfiguration\n"
    );
}

// A cancelled query closes its connection instead of running out its limit.
#[cfg(unix)]
#[test]
fn bundled_std_net_dns_query_ends_when_its_task_is_cancelled() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let accepted = std::time::Instant::now();
        // Reads the handshake's first bytes and never answers them.
        let mut buffer = [0; 4096];
        while std::io::Read::read(&mut stream, &mut buffer).is_ok_and(|read| read > 0) {}
        accepted.elapsed()
    });
    let (stdout, _) = run_net_program(
        "std_net_dns_cancel",
        zirk_runtime_core::permission_grant::ResourceScopes {
            network_connect: [
                "dns://allowed.test".to_owned(),
                format!("tls://127.0.0.1:{port}"),
            ]
            .into(),
            ..Default::default()
        },
        &format!(
            r#"import {{ DNSResolver }} from std.net::dns;
import {{ SocketAddress, IPAddress }} from std.net::address;
import {{ stdout }} from std.io;

fn ask(address: IPAddress): Void {{
    match DNSResolver.over_tls(SocketAddress(address, {port} as UInt16), "resolver.test") {{
        Ok(resolver) => {{
            match resolver.query_a("allowed.test") {{
                Ok(_) => stdout.println("answered");
                Error(_) => {{}}
            }};
        }}
        Error(error) => stdout.println(error);
    }};
}}

fn cancel_later(job: Job<Void>): Boolean {{
    Timer.sleep(500ms);
    job.cancel();
    return true;
}}

fn wait_for_answer(): Void {{
    match IPAddress.parse("127.0.0.1") {{
        Ok(address) => ask(address);
        Error(error) => stdout.println(error);
    }};
}}

fn main(): Void {{
    concurrent {{
        inmut job = spawn {{
            wait_for_answer();
        }};
        inmut cancelled: Boolean = cancel_later(job);
        _ = job;
    }}
    stdout.println("cancelled");
}}
"#
        ),
    );
    assert_eq!(stdout, "cancelled\n");
    let open = server.join().unwrap();
    // An attempt alone would hold the connection for three seconds.
    assert!(open < std::time::Duration::from_millis(2500), "{open:?}");
}

#[test]
fn a_void_static_method_of_an_imported_class_is_a_statement() {
    let dir = workspace("imported_static_void");
    std::fs::write(
        dir.join("log.zrk"),
        "import { stdout } from std.io;\n\
         share class Log { static line(text: String): Void { stdout.println(text); } }\n\
         share class Box<T> { static open(): Void { stdout.println(\"open\"); } }\n",
    )
    .expect("write the imported module");
    let file = dir.join("main.zrk");
    write_entry(
        &file,
        "import { Log, Box } from \"./log\";\n\
         fn main(): Void { Log.line(\"imported\"); Box.open(); }\n",
    )
    .expect("write the entry module");

    let output = TestCommand::new(compiler())
        .args(["run", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run the compiler");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "imported\nopen\n"
    );
}

/// The browser interpreter has no job handles, so this case is native only.
#[test]
fn a_narrowed_field_cleared_by_a_task_is_tested_again() {
    let output = zirk_with_env(
        "import { stdout } from std.io;\n\
         class Box { mut text: String?; construct(text: String?) { this.text = text; } }\n\
         fn cleared(box: Box): Boolean { box.text = null; return true; }\n\
         fn main(): Void {\n\
             mut box: Box = Box(\"one\");\n\
             inmut alias = box;\n\
             if box.text != null {\n\
                 concurrent { mut done: Boolean = cleared(alias); }\n\
                 try { mut text: String = box.text; stdout.println(text); }\n\
                 catch InvalidCastError(_) { stdout.println(\"cleared\"); }\n\
             }\n\
         }\n\
         main();\n",
        "narrowed_field_task",
        &[],
    );

    assert_eq!(normalize(&output.stdout), "cleared\n", "{}", output.stderr);
}

#[test]
fn a_precompiled_package_keeps_its_names_apart_from_the_programs() {
    let (root, home) = precompiled_package_fixture(
        "precompiled_clash",
        "",
        "share class Label { inmut text: String; construct(text: String) { this.text = text; } show(): String { return this.text; } }\n\
         share fn describe(): String { return \"library\"; }\n\
         share fn labelled(): String { return Label(describe()).show(); }\n",
        "import { labelled } from acme.pre;\n\
         import { stdout } from std.io;\n\
         class Label { show(): String { return \"program label\"; } }\n\
         fn describe(): String { return \"program\"; }\n\
         stdout.println(labelled());\n\
         stdout.println(describe());\n\
         stdout.println(Label().show());\n",
    );

    let output = run_zirk(&root.join("app"), &home, &["run", "."]);

    expect_success(&output);
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "library\nprogram\nprogram label\n"
    );
}

#[test]
fn a_precompiled_package_and_the_program_compare_their_own_records() {
    let (root, home) = precompiled_package_fixture(
        "precompiled_equality",
        "",
        "type Label = { text: String };\n\
         share fn alike(): Boolean { inmut a: Label = { text: \"a\" }; inmut b: Label = { text: \"a\" }; return a == b; }\n",
        "import { alike } from acme.pre;\n\
         import { stdout } from std.io;\n\
         type Size = { width: Int32 };\n\
         fn differ(): Boolean { inmut a: Size = { width: 1 }; inmut b: Size = { width: 2 }; return a != b; }\n\
         stdout.println(alike());\n\
         stdout.println(differ());\n",
    );

    let output = run_zirk(&root.join("app"), &home, &["run", "."]);

    expect_success(&output);
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "true\ntrue\n"
    );
}

#[test]
fn a_program_contract_named_like_a_library_contract_is_the_programs_own() {
    let output = zirk_with_env(
        "import { stdout } from std.io;\n\
         contract JSONCodec<T> { code(): String; }\n\
         contract EnvironmentParsable<T> { parsed(): String; }\n\
         trait Stringifiable { label(): String; }\n\
         class Item implements JSONCodec<Item>, EnvironmentParsable<Item>, Stringifiable {\n\
             code(): String { return \"code\"; }\n\
             parsed(): String { return \"parsed\"; }\n\
             label(): String { return \"label\"; }\n\
         }\n\
         fn main(): Void {\n\
             inmut item = Item();\n\
             stdout.println(item.code());\n\
             stdout.println(item.parsed());\n\
             stdout.println(item.label());\n\
         }\n\
         main();\n",
        "own_library_contract_names",
        &[],
    );

    assert_eq!(
        normalize(&output.stdout),
        "code\nparsed\nlabel\n",
        "{}",
        output.stderr
    );
}

#[test]
fn a_library_contract_is_recognized_beside_a_program_contract_of_its_name() {
    let dir = workspace("library_contract_beside_own");
    std::fs::create_dir_all(dir.join("shapes/src")).unwrap();
    std::fs::create_dir_all(dir.join("app/src")).unwrap();
    std::fs::write(
        dir.join("shapes/.zkinit"),
        "project { name: \"acme.shapes\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("shapes/src/package.zrk"),
        "package acme.shapes;\n\
         import { JSONCodec, JSON } from std.json;\n\
         import { Stringifiable } from std.io;\n\
         share class Point implements JSONCodec<Point> { inmut x: Int32; construct(x: Int32) { this.x = x; } }\n\
         share class Tag implements Stringifiable { construct() {} #override to_string(): String { return \"a tag\"; } }\n\
         share fn encoded(): String { try { return JSON.stringify(Point(4)); } catch JsonConversionError(_) { return \"error\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("app/.zkinit"),
        "project { name: \"contracts.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.shapes: { from: \"path:../shapes\"; version: \"^1.0\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("app/src/main.zrk"),
        "import { encoded, Tag } from acme.shapes;\n\
         import { stdout } from std.io;\n\
         contract JSONCodec<T> { code(): String; }\n\
         trait Stringifiable { label(): String; }\n\
         stdout.println(encoded());\n\
         stdout.println(Tag());\n",
    )
    .unwrap();
    let home = workspace("library_contract_beside_own_home");
    expect_success(&run_zirk(&dir.join("app"), &home, &["install"]));

    let output = run_zirk(&dir.join("app"), &home, &["run", "."]);

    expect_success(&output);
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "{\"x\":4}\na tag\n"
    );
}

#[test]
fn a_programs_enum_named_like_a_library_enum_has_none_of_its_members() {
    let output = zirk_with_env(
        "import { stdout } from std.io;\n\
         enum HTTPStatus { Fine }\n\
         fn main(): Void { stdout.println(HTTPStatus.Fine.code); }\n\
         main();\n",
        "own_http_status",
        &[],
    );

    assert_ne!(output.status, 0, "{}", output.stdout);
    assert!(output.stderr.contains("error[E"), "{}", output.stderr);
}

/// One request to a limits fixture: over plain TCP, TLS with HTTP/1.1 or
/// HTTP/2. Returns the status, or `None` while nothing is listening yet.
async fn limits_fixture_request(
    port: u16,
    tls: Option<&'static str>,
    path: &str,
    fields: &[(&str, &str)],
    body: &'static [u8],
) -> Option<(u16, Vec<u8>)> {
    use http_body_util::BodyExt;

    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .ok()?;
    let mut request = http::Request::builder()
        .method("POST")
        .header("host", "localhost");
    for (name, value) in fields {
        request = request.header(*name, *value);
    }
    let body = http_body_util::Full::new(bytes::Bytes::from_static(body));
    let response = match tls {
        None => {
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
                    .await
                    .unwrap();
            tokio::spawn(connection);
            sender
                .send_request(request.uri(path).body(body).unwrap())
                .await
                .unwrap()
        }
        Some(protocol) => {
            let mut roots = tokio_rustls::rustls::RootCertStore::empty();
            roots
                .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
                    include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der").to_vec(),
                ))
                .unwrap();
            let mut config = tokio_rustls::rustls::ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth();
            config.alpn_protocols = vec![protocol.as_bytes().to_vec()];
            let stream = tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
                .connect(
                    tokio_rustls::rustls::pki_types::ServerName::try_from("localhost").unwrap(),
                    stream,
                )
                .await
                .unwrap();
            let io = hyper_util::rt::TokioIo::new(stream);
            if protocol == "h2" {
                let (mut sender, connection) =
                    hyper::client::conn::http2::handshake(hyper_util::rt::TokioExecutor::new(), io)
                        .await
                        .unwrap();
                tokio::spawn(connection);
                let uri = format!("https://localhost:{port}{path}");
                let mut request = request.uri(uri).body(body).unwrap();
                request.headers_mut().remove("host");
                sender.send_request(request).await.unwrap()
            } else {
                let (mut sender, connection) =
                    hyper::client::conn::http1::handshake(io).await.unwrap();
                tokio::spawn(connection);
                sender
                    .send_request(request.uri(path).body(body).unwrap())
                    .await
                    .unwrap()
            }
        }
    };
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    Some((status, body.to_vec()))
}

/// Every public serving method takes the limits. Each TCP and TLS method
/// refuses a body one byte over them; the WebSocket methods refuse an upgrade
/// with too many headers; the HTTP/3 methods accept them, and are exercised
/// over the network by the runtime tests.
#[test]
fn every_http_serving_method_accepts_server_limits() {
    let reserved: Vec<_> = (0..12)
        .map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap())
        .collect();
    let ports: Vec<u16> = reserved
        .iter()
        .map(|listener| listener.local_addr().unwrap().port())
        .collect();
    drop(reserved);
    let byte_literal = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let certificate = byte_literal(include_bytes!(
        "../../zirk-runtime/testdata/tls-loopback-cert.der"
    ));
    let private_key = byte_literal(include_bytes!(
        "../../zirk-runtime/testdata/tls-loopback-key.der"
    ));

    let template = r#"
import { HTTPError, HTTPHeaders, HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer, HTTPServerControl, HTTPServerLimits, HTTPServerOptions, HTTPWebSocket } from std.http;
import { TCPListener, TCPStream } from std.net::tcp;
import { TLSListener, TLSStream } from std.net::tls;
import { stdout } from std.io;

fn limits(): HTTPServerLimits {
    return match HTTPServerLimits.create(max_body_bytes: 4, handler_timeout_ms: 500) {
        Ok(value) => value;
        Error(_) => HTTPServerLimits.defaults();
    };
}
fn few_headers(): HTTPServerLimits {
    return match HTTPServerLimits.create(max_header_count: 2) {
        Ok(value) => value;
        Error(_) => HTTPServerLimits.defaults();
    };
}
fn check(name: String, result: Result<HTTPServerLimits, HTTPError>): Void {
    match result {
        Ok(value) => stdout.println(name + ":accepted " + value.max_header_bytes().to_string() + " " + value.max_header_count().to_string() + " " + value.max_body_bytes().to_string() + " " + value.max_multipart_parts().to_string() + " " + value.handler_timeout_ms().to_string());
        Error(error) => stdout.println(name + ":" + error.to_string());
    }
}
fn chunk(index: UInt64): Array<Byte> {
    mut part: Array<Byte> = [];
    if index < 2 {
        Timer.sleep(400ms);
        part = [111 as Byte, 107 as Byte];
    }
    return part;
}
fn handle(request: HTTPRequest): HTTPResponse {
    stdout.println("handled " + request.target());
    if request.target() == "/slow" {
        try {
            Timer.sleep(10s);
        } finally {
            stdout.println("released");
        }
    }
    if request.target() == "/stream" {
        return HTTPResponse.from_stream(200, HTTPHeaders.create(), chunk) ?? HTTPResponse.from_text(500, "no stream");
    }
    return HTTPResponse.from_text(200, "ok");
}
fn route(request: HTTPRequest, parameters: HTTPRouteParameters): HTTPResponse {
    return handle(request);
}
fn router(): HTTPRouter {
    mut value: HTTPRouter = HTTPRouter();
    _ = value.route(HTTPMethod.Post, "/:name", route);
    return value;
}
fn session(socket: HTTPWebSocket): Void {
    stdout.println("session");
}
fn served(name: String, result: Result<UInt64, HTTPError>): Void {
    match result {
        Ok(count) => stdout.println(name + " " + count.to_string());
        Error(error) => stdout.println(name + " " + error.to_string());
    }
}
fn done(name: String, result: Result<Void, HTTPError>): Void {
    match result {
        Ok(_) => stdout.println(name + " ok");
        Error(error) => stdout.println(name + " " + error.to_string());
    }
}

fn plain(listener: TCPListener, other: TCPListener): Void {
    match listener.accept() {
        Ok(stream) => done("serve_once", HTTPServer.serve_once(stream, handle, limits()));
        Error(_) => stdout.println("accept failed");
    }
    match listener.accept() {
        Ok(stream) => done("serve_once exact", HTTPServer.serve_once(stream, handle, limits: limits()));
        Error(_) => stdout.println("accept failed");
    }
    match listener.accept() {
        Ok(stream) => done("serve_once expired", HTTPServer.serve_once(stream, handle, limits()));
        Error(_) => stdout.println("accept failed");
    }
    Timer.sleep(1ms);
    stdout.println("caller still running");
    match listener.accept() {
        Ok(stream) => done("serve_once streaming", HTTPServer.serve_once(stream, handle, limits()));
        Error(_) => stdout.println("accept failed");
    }
    done("serve_next", HTTPServer.serve_next(listener, handle, limits()));
    served("serve_many", HTTPServer.serve_many(listener, 1, handle, limits()));
    served("router.serve", router().serve(listener, 1, limits()));
    served("serve_many_and_close", HTTPServer.serve_many_and_close(listener, 1, handle, limits()));
    served("router.serve_and_close", router().serve_and_close(other, 1, limits()));
}

fn controlled(listener: TCPListener, other: TCPListener, control: HTTPServerControl, options: HTTPServerOptions): Void {
    served("serve_until_shutdown", HTTPServer.serve_until_shutdown(listener, control, options, handle, limits()));
    served("router.serve_until_shutdown", router().serve_until_shutdown(other, control, options, limits()));
}

fn secure(listener: TLSListener): Void {
    match listener.accept() {
        Ok(stream) => done("serve_tls_once", HTTPServer.serve_tls_once(stream, handle, limits()));
        Error(_) => stdout.println("accept failed");
    }
    match listener.accept() {
        Ok(stream) => done("serve_tls_many", HTTPServer.serve_tls_many(stream, 1, handle, limits()));
        Error(_) => stdout.println("accept failed");
    }
    match listener.accept() {
        Ok(stream) => done("router.serve_tls_many", router().serve_tls_many(stream, 1, limits()));
        Error(_) => stdout.println("accept failed");
    }
    served("serve_tls_many_connections", HTTPServer.serve_tls_many_connections(listener, 1, handle, limits()));
    served("router.serve_tls", router().serve_tls(listener, 1, limits()));
    served("router.serve_tls_and_close", router().serve_tls_and_close(listener, 1, limits()));
}

fn secure_controlled(listener: TLSListener, other: TLSListener, control: HTTPServerControl, options: HTTPServerOptions): Void {
    served("serve_tls_until_shutdown", HTTPServer.serve_tls_until_shutdown(listener, control, options, handle, limits()));
    served("router.serve_tls_until_shutdown", router().serve_tls_until_shutdown(other, control, options, limits()));
}

fn websockets(listener: TCPListener, secure_listener: TLSListener): Void {
    mut origins: List<String> = List();
    mut protocols: List<String> = List();
    match listener.accept() {
        Ok(stream) => done("serve_websocket_once", HTTPServer.serve_websocket_once(stream, "/socket", origins, protocols, 1, session, true, few_headers()));
        Error(_) => stdout.println("accept failed");
    }
    match secure_listener.accept() {
        Ok(stream) => done("serve_tls_websocket_once", HTTPServer.serve_tls_websocket_once(stream, "/socket", origins, protocols, 1, session, true, few_headers()));
        Error(_) => stdout.println("accept failed");
    }
}

fn quic(control: HTTPServerControl, options: HTTPServerOptions): Void {
    mut chain: Array<Array<Byte>> = [];
    mut key: Array<Byte> = [];
    mut origins: List<String> = List();
    mut protocols: List<String> = List();
    served("serve_http3", HTTPServer.serve_http3("udp://127.0.0.1:8443", chain, key, 1, 1, handle, limits()));
    served("control.serve_http3", HTTPServerControl.serve_http3(control, "udp://127.0.0.1:8443", chain, key, options, handle, limits()));
    served("router.serve_http3", router().serve_http3(control, "udp://127.0.0.1:8443", chain, key, options, limits()));
    done("serve_http3_websocket_once", HTTPServer.serve_http3_websocket_once("udp://127.0.0.1:8443", chain, key, "/socket", origins, protocols, 1, session, true, 1000, few_headers()));
}

fn forever_server(): Int32 {
    match TCPListener.bind("tcp://127.0.0.1:{P9}") {
        Ok(listener) => served("serve_forever", HTTPServer.serve_forever(listener, handle, limits()));
        Error(_) => stdout.println("listen failed");
    }
    return 0;
}
fn forever_router(): Int32 {
    match TCPListener.bind("tcp://127.0.0.1:{P10}") {
        Ok(listener) => served("router.serve_forever", router().serve_forever(listener, limits()));
        Error(_) => stdout.println("listen failed");
    }
    return 0;
}
fn forever_tls(): Int32 {
    mut certificate: Array<Byte> = [{CERT}];
    mut key: Array<Byte> = [{KEY}];
    mut chain: Array<Array<Byte>> = [certificate];
    match HTTPServer.bind_tls("tcp://127.0.0.1:{P11}", chain, key) {
        Ok(listener) => served("router.serve_tls_forever", router().serve_tls_forever(listener, limits()));
        Error(error) => stdout.println(error.to_string());
    }
    return 0;
}

fn main(): Void {
    check("bytes-zero", HTTPServerLimits.create(max_header_bytes: 0));
    check("bytes-over", HTTPServerLimits.create(max_header_bytes: 65537));
    check("count-zero", HTTPServerLimits.create(max_header_count: 0));
    check("count-over", HTTPServerLimits.create(max_header_count: 257));
    check("body-over", HTTPServerLimits.create(max_body_bytes: 16777217));
    check("parts-zero", HTTPServerLimits.create(max_multipart_parts: 0));
    check("parts-over", HTTPServerLimits.create(max_multipart_parts: 257));
    check("time-zero", HTTPServerLimits.create(handler_timeout_ms: 0));
    check("time-over", HTTPServerLimits.create(handler_timeout_ms: 3600001));
    check("defaults", HTTPServerLimits.create());
    check("largest", HTTPServerLimits.create(max_body_bytes: 0, handler_timeout_ms: 3600000));

    mut certificate: Array<Byte> = [{CERT}];
    mut key: Array<Byte> = [{KEY}];
    mut chain: Array<Array<Byte>> = [certificate];
    match HTTPServerControl.create() {
        Error(_) => stdout.println("control failed");
        Ok(control) => match HTTPServerOptions.create(max_requests: 1) {
            Error(_) => stdout.println("options failed");
            Ok(options) => {
                quic(control, options);
                match TCPListener.bind("tcp://127.0.0.1:{P0}") {
                    Error(_) => stdout.println("listen failed");
                    Ok(first) => match TCPListener.bind("tcp://127.0.0.1:{P1}") {
                        Error(_) => stdout.println("listen failed");
                        Ok(second) => plain(first, second);
                    };
                }
                match TCPListener.bind("tcp://127.0.0.1:{P2}") {
                    Error(_) => stdout.println("listen failed");
                    Ok(first) => match TCPListener.bind("tcp://127.0.0.1:{P3}") {
                        Error(_) => stdout.println("listen failed");
                        Ok(second) => controlled(first, second, control, options);
                    };
                }
                match HTTPServer.bind_tls("tcp://127.0.0.1:{P4}", chain, key) {
                    Error(error) => stdout.println(error.to_string());
                    Ok(listener) => secure(listener);
                }
                match HTTPServer.bind_tls("tcp://127.0.0.1:{P5}", chain, key) {
                    Error(error) => stdout.println(error.to_string());
                    Ok(first) => match HTTPServer.bind_tls("tcp://127.0.0.1:{P6}", chain, key) {
                        Error(error) => stdout.println(error.to_string());
                        Ok(second) => secure_controlled(first, second, control, options);
                    };
                }
                match TCPListener.bind("tcp://127.0.0.1:{P7}") {
                    Error(_) => stdout.println("listen failed");
                    Ok(listener) => match HTTPServer.bind_tls("tcp://127.0.0.1:{P8}", chain, key) {
                        Error(error) => stdout.println(error.to_string());
                        Ok(secure_listener) => websockets(listener, secure_listener);
                    };
                }
            }
        };
    }
    mut running = Concurrent.of(
        (): Int32 => forever_server(),
        (): Int32 => forever_router(),
        (): Int32 => forever_tls(),
    ).settled();
    _ = running;
}
"#;
    let mut source = template
        .replace("{CERT}", &certificate)
        .replace("{KEY}", &private_key);
    for (index, port) in ports.iter().enumerate() {
        source = source.replace(&format!("{{P{index}}}"), &port.to_string());
    }

    let project = workspace("http_server_limits");
    let home = workspace("http_server_limits_home");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let addresses = ports
        .iter()
        .map(|port| format!("\"127.0.0.1:{port}\""))
        .collect::<Vec<_>>()
        .join(", ");
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"std.http.server.limits.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [{addresses}, \"127.0.0.1:8443\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    write_entry(project.join("src/main.zrk"), source).unwrap();
    seed_exact_test_consent(&project, &home);

    // Built first, so that only the program itself is left running.
    let build = TestCommand::new(compiler())
        .args(["build", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let mut command = TestCommand::new(compiler());
    command
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // The servers that never return are ended together with the compiler that
    // started them.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn().unwrap();

    let peer_ports = ports.clone();
    let peer = std::panic::catch_unwind(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let send = async |index: usize,
                              tls: Option<&'static str>,
                              path: &str,
                              fields: &[(&str, &str)],
                              body: &'static [u8]| {
                let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
                loop {
                    let request =
                        limits_fixture_request(peer_ports[index], tls, path, fields, body);
                    let answer = tokio::time::timeout(STARTUP_TIMEOUT, request)
                        .await
                        .unwrap_or_else(|_| panic!("no answer from port {index} {path}"));
                    if let Some(answer) = answer {
                        return answer;
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "port {index} never listened"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            };
            let over: &[u8] = b"12345";
            // serve_once, over and exactly at the limit, then handler time.
            assert_eq!(send(0, None, "/a", &[], over).await.0, 413);
            assert_eq!(send(0, None, "/exact", &[], b"1234").await.0, 200);
            assert_eq!(send(0, None, "/slow", &[], b"").await.0, 503);
            // A response already started is not cut by the handler's time.
            let plain: &[(&str, &str)] = &[("accept-encoding", "identity")];
            let streamed = send(0, None, "/stream", plain, b"").await;
            assert_eq!(streamed, (200, b"okok".to_vec()));
            for method in 0..4 {
                assert_eq!(send(0, None, "/a", &[], over).await.0, 413, "{method}");
            }
            assert_eq!(send(1, None, "/a", &[], over).await.0, 413);
            assert_eq!(send(2, None, "/a", &[], over).await.0, 413);
            assert_eq!(send(3, None, "/a", &[], over).await.0, 413);
            assert_eq!(send(4, Some("http/1.1"), "/a", &[], over).await.0, 413);
            assert_eq!(send(4, Some("h2"), "/a", &[], over).await.0, 413);
            assert_eq!(send(4, Some("h2"), "/a", &[], over).await.0, 413);
            for _ in 0..3 {
                assert_eq!(send(4, Some("http/1.1"), "/a", &[], over).await.0, 413);
            }
            assert_eq!(send(5, Some("h2"), "/a", &[], over).await.0, 413);
            assert_eq!(send(6, Some("http/1.1"), "/a", &[], over).await.0, 413);
            let many: &[(&str, &str)] = &[("x-a", "1"), ("x-b", "2")];
            assert_eq!(send(7, None, "/socket", many, b"").await.0, 431);
            assert_eq!(send(8, Some("http/1.1"), "/socket", many, b"").await.0, 431);
            assert_eq!(send(9, None, "/a", &[], over).await.0, 413);
            assert_eq!(send(10, None, "/a", &[], over).await.0, 413);
            assert_eq!(send(11, Some("h2"), "/a", &[], over).await.0, 413);
            // The handlers still run for a request within the limits.
            assert_eq!(send(9, None, "/last", &[], b"").await.0, 200);
        });
    });
    #[cfg(unix)]
    let _ = nix::sys::signal::killpg(
        nix::unistd::Pid::from_raw(child.id() as i32),
        nix::sys::signal::Signal::SIGKILL,
    );
    end_program(&mut child);
    let output = child.wait_with_output().unwrap();
    let stdout = normalize(&String::from_utf8_lossy(&output.stdout));
    let stderr = String::from_utf8_lossy(&output.stderr);
    if peer.is_err() {
        panic!("peer failed\nstdout: {stdout}\nstderr: {stderr}");
    }
    assert_eq!(
        stdout,
        "bytes-zero:InvalidArgument\nbytes-over:InvalidArgument\ncount-zero:InvalidArgument\n\
         count-over:InvalidArgument\nbody-over:InvalidArgument\nparts-zero:InvalidArgument\n\
         parts-over:InvalidArgument\ntime-zero:InvalidArgument\ntime-over:InvalidArgument\n\
         defaults:accepted 65536 256 16777216 256 30000\n\
         largest:accepted 65536 256 0 256 3600000\n\
         serve_http3 Protocol\ncontrol.serve_http3 Protocol\nrouter.serve_http3 Protocol\n\
         serve_http3_websocket_once Protocol\n\
         serve_once ok\nhandled /exact\nserve_once exact ok\n\
         handled /slow\nreleased\nserve_once expired Timeout\ncaller still running\n\
         handled /stream\nserve_once streaming ok\nserve_next ok\nserve_many 1\n\
         router.serve 1\nserve_many_and_close 1\nrouter.serve_and_close 1\n\
         serve_until_shutdown 1\nrouter.serve_until_shutdown 1\n\
         serve_tls_once ok\nserve_tls_many ok\nrouter.serve_tls_many ok\n\
         serve_tls_many_connections 1\nrouter.serve_tls 1\nrouter.serve_tls_and_close 1\n\
         serve_tls_until_shutdown 1\nrouter.serve_tls_until_shutdown 1\n\
         serve_websocket_once ok\nserve_tls_websocket_once ok\n\
         handled /last\n",
        "stderr: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn a_program_left_behind_by_an_interrupted_harness_is_ended() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    // Stands in for the test process: it starts a program and never returns.
    let mut harness = Command::new("/bin/sh")
        .args(["-c", "sleep 600 >/dev/null & echo $!; wait"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the stand-in harness");
    let mut line = String::new();
    BufReader::new(harness.stdout.take().expect("piped stdout"))
        .read_line(&mut line)
        .expect("the program's process id");
    let program = line.trim().to_owned();
    let running = || {
        Command::new("/bin/kill")
            .args(["-0", &program])
            .stderr(Stdio::null())
            .status()
            .expect("probe the program")
            .success()
    };

    let mut watcher = orphans::watch(harness.id()).expect("start the watcher");
    // Long enough for the watcher to have seen the program once.
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert!(running(), "the program must run while its harness does");
    harness.kill().expect("interrupt the harness");
    harness.wait().expect("reap the harness");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while running() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let survived = running();
    if survived {
        let _ = Command::new("/bin/kill").args(["-9", &program]).status();
    }
    watcher.wait().expect("the watcher ends with its harness");
    assert!(!survived, "the program outlived its harness");
}

/// Each way of reaching a dependency's raw memory operations. A write that
/// runs without consent changes what the function returns.
fn native_memory_fixture(name: &str) -> (PathBuf, PathBuf) {
    let alpha = r#"share type Raw = Pointer<Int32>;
share fn peek(): Int32 {
    mut x = 41;
    mut seen = 0;
    unsafe { mut p: Raw = Pointer.from(x); seen = p.offset(0).read(); }
    return seen;
}
share fn poke(value: Int32): Int32 {
    mut x = 1;
    unsafe { mut p = Pointer.from(x); p.write(value); }
    return x;
}
share fn recast(): Int32 {
    mut x = 3;
    mut seen = 0;
    unsafe {
        mut p = Pointer.from(x);
        seen = 100 + (p as Pointer<UInt32>).read() as Int32;
    }
    return seen;
}
share fn in_closure(): Fn() => Int32 { return (): Int32 => { return peek(); }; }
share fn in_generic<T>(value: T): T {
    mut x = 1;
    unsafe { mut p = Pointer.from(x); p.write(2); }
    return value;
}
share trait Peeking {
    from_trait(): Int32 {
        mut x = 13;
        mut seen = 0;
        unsafe { seen = Pointer.from(x).read(); }
        return seen;
    }
}
share class Reader {
    public inherited(): Int32 {
        mut x = 5;
        mut seen = 0;
        unsafe { seen = Pointer.from(x).read(); }
        return seen;
    }
}
share fn dec Peeked() {
    function(target) {
        match target.transform {
            Wrap(wrapper) => {
                match target.wrap {
                    Around(next) => {
                        mut x = 9;
                        unsafe { mut p = Pointer.from(x); p.write(10); }
                        return next();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
"#;
    let app = r#"import { peek, poke, recast, in_closure, in_generic, Reader, Peeked, Peeking } from acme.alpha;
import { stdout } from std.io;
class App extends Reader {}
class Peeker implements Peeking {}
@Peeked()
fn decorated(): String { return "decorated ran"; }
try { stdout.println(peek()); } catch PermissionDeniedError(_) { stdout.println("read denied"); }
try { stdout.println(poke(7)); } catch PermissionDeniedError(_) { stdout.println("write denied"); }
try { stdout.println(recast()); } catch PermissionDeniedError(_) { stdout.println("cast denied"); }
mut closure = in_closure();
try { stdout.println(closure()); } catch PermissionDeniedError(_) { stdout.println("closure denied"); }
try { stdout.println(in_generic(6)); } catch PermissionDeniedError(_) { stdout.println("generic denied"); }
try { stdout.println(App().inherited()); } catch PermissionDeniedError(_) { stdout.println("method denied"); }
try { stdout.println(decorated()); } catch PermissionDeniedError(_) { stdout.println("decorator denied"); }
inmut peeker: Peeker = Peeker();
try { stdout.println(peeker.from_trait()); } catch PermissionDeniedError(_) { stdout.println("trait denied"); }
fn own(): Void {
    mut y = 12;
    unsafe { stdout.println(Pointer.from(y).read()); }
}
own();
"#;
    let (project, home) = two_package_project(name, app, alpha, "");
    let manifest = project.join("vendor/alpha/.zkinit");
    let source = std::fs::read_to_string(&manifest).unwrap().replace(
        "requires { environment.read; }",
        "requires { native.call; }",
    );
    std::fs::write(&manifest, source).unwrap();
    relock(&project, &home);
    (project, home)
}

#[test]
fn a_dependency_memory_operation_never_runs_without_consent() {
    let (project, home) = native_memory_fixture("native_memory_denied");
    // Consent given to the application is not the dependency's.
    let mut scopes = zirk_runtime_core::permission_grant::PermissionScopes::default();
    scopes.of_mut("local").native_call = true;
    seed_exact_test_consent_with_scopes(&project, &home, scopes);
    let output = run_native_consent_fixture(&project, &home);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{:?} {stderr}", output.status);
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "read denied\n\
         write denied\n\
         cast denied\n\
         closure denied\n\
         generic denied\n\
         method denied\n\
         decorator denied\n\
         trait denied\n\
         12\n"
    );
    assert!(
        stderr.contains("denied native.call for native functions (requested by acme.alpha"),
        "{stderr}"
    );
}

#[test]
fn an_approved_dependency_memory_operation_runs() {
    let (project, home) = native_memory_fixture("native_memory_approved");
    let mut scopes = zirk_runtime_core::permission_grant::PermissionScopes::default();
    scopes.of_mut("acme.alpha").native_call = true;
    seed_exact_test_consent_with_scopes(&project, &home, scopes);
    let output = run_native_consent_fixture(&project, &home);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "41\n7\n103\n41\n6\n5\ndecorated ran\n13\n12\n"
    );
}

#[test]
fn a_precompiled_package_cannot_bring_unsafe_memory_operations() {
    let (root, home) = precompiled_package_fixture(
        "precompiled_memory",
        "requires { native.call; }\n",
        "share fn probe(): String { mut x = 1; unsafe { mut p = Pointer.from(x); p.write(2); } return \"ran\"; }\n",
        PRECOMPILED_READER_APP,
    );
    let refused = |expected: &str| {
        let output = run_zirk(&root.join("app"), &home, &["run", "."]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty(), "{stderr}");
        assert!(stderr.contains(expected), "{stderr}");
    };
    refused("cannot use unsafe memory operations from a precompiled package yet");

    edit_precompiled_dependency(&root, &home, |_, manifest| {
        *manifest = manifest.replace("native.call;", "");
    });
    refused("uses unsafe memory operations without requiring `native.call`");
}

/// Code a dependency wrote that ends up inside the application's functions and
/// objects: the wrappers its decorators generate, a trait default, and
/// a field initializer of a class the application extends.
fn inherited_code_fixture(name: &str) -> (PathBuf, PathBuf) {
    let alpha = r#"import { Env } from std.environment;
fn answer_here(value: String?): String { return value ?? "denied"; }
share trait Reporting {
    from_trait(): String { return answer_here(Env.get("SHARED_VALUE")); }
}
share class Base {
    public initial: String = answer_here(Env.get("SHARED_VALUE"));
    construct() {}
}
share fn dec Traced() {
    function(target) {
        match target.transform {
            Wrap(wrapper) => {
                match target.wrap {
                    After(result, transform) => { transform(result + " " + (match Env.get("SHARED_VALUE") { Ok(value) => value, Error(_) => "denied" })); }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
share fn dec Surrounded() {
    function(target) {
        match target.transform {
            Wrap(wrapper) => {
                match target.wrap {
                    Around(next) => { mut seen = match Env.get("SHARED_VALUE") { Ok(value) => value, Error(_) => "denied" }; return seen + " " + next(); }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
share fn dec Prefixed() {
    function(target) {
        match target.transform {
            Wrap(wrapper) => {
                match target.wrap {
                    Around(next) => { return (match Env.get("SHARED_VALUE") { Ok(value) => value, Error(_) => "denied" }) + " " + next(); }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
"#;
    let app = r#"import { Reporting, Base, Traced, Surrounded, Prefixed } from acme.alpha;
import { Env } from std.environment;
import { stdout } from std.io;
fn answer(value: String?): String { return value ?? "denied"; }
fn own(): String { return answer(Env.get("SHARED_VALUE")); }
class App implements Reporting {}
class Child extends Base {
    construct() { super(); }
}
@Traced()
fn traced(): String { return "traced " + own(); }
@Surrounded()
fn surrounded(): String { return "surrounded " + own(); }
@Prefixed()
fn prefixed(): String { return own(); }
inmut app: App = App();
stdout.println("trait " + app.from_trait());
stdout.println("field " + Base().initial);
stdout.println("inherited " + Child().initial);
stdout.println(traced());
stdout.println(surrounded());
stdout.println("prefixed " + prefixed());
stdout.println("app " + own());
"#;
    two_package_project(name, app, alpha, "")
}

#[test]
fn inherited_and_generated_dependency_code_does_not_use_application_consent() {
    let (project, home) = inherited_code_fixture("requester_inherited_code_app");
    seed_shared_value_consent(&project, &home, "local");
    assert_eq!(
        run_with_shared_value(&project, &home),
        "trait denied\n\
         field denied\n\
         inherited denied\n\
         traced value denied\n\
         denied surrounded value\n\
         prefixed denied value\n\
         app value\n"
    );
}

#[test]
fn inherited_and_generated_dependency_code_uses_its_package_consent() {
    let (project, home) = inherited_code_fixture("requester_inherited_code_dependency");
    seed_shared_value_consent(&project, &home, "acme.alpha");
    assert_eq!(
        run_with_shared_value(&project, &home),
        "trait value\n\
         field value\n\
         inherited value\n\
         traced denied value\n\
         value surrounded denied\n\
         prefixed value denied\n\
         app denied\n"
    );
}

// A stream upgrade and a listener take the same value, and a refused upgrade
// leaves nothing of it behind.
#[cfg(unix)]
#[test]
fn bundled_std_net_tls_configuration_upgrades_and_listens() {
    let echo = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = echo.local_addr().unwrap().port();
    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der");
    let server_config = std::sync::Arc::new(
        tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                    certificate.to_vec(),
                )],
                tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(private_key.to_vec())
                    .unwrap(),
            )
            .unwrap(),
    );
    std::thread::spawn(move || {
        // One thread each: the program leaves connections open.
        while let Ok((socket, _)) = echo.accept() {
            let connection =
                tokio_rustls::rustls::ServerConnection::new(server_config.clone()).unwrap();
            std::thread::spawn(move || {
                let mut tls = tokio_rustls::rustls::StreamOwned::new(connection, socket);
                let mut request = [0; 4];
                if std::io::Read::read_exact(&mut tls, &mut request).is_ok() {
                    let _ = std::io::Write::write_all(&mut tls, b"pong");
                }
            });
        }
    });
    let listen = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    // Connects to the program's listener once it is there.
    let client = std::thread::spawn(move || -> Result<(), String> {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let socket = loop {
            match std::net::TcpStream::connect(("127.0.0.1", listen)) {
                Ok(socket) => break socket,
                Err(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => return Err(error.to_string()),
            }
        };
        let mut roots = tokio_rustls::rustls::RootCertStore::empty();
        roots
            .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
                root.to_vec(),
            ))
            .map_err(|error| error.to_string())?;
        let config = tokio_rustls::rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = tokio_rustls::rustls::pki_types::ServerName::try_from("127.0.0.1")
            .map_err(|error| error.to_string())?;
        let connection =
            tokio_rustls::rustls::ClientConnection::new(std::sync::Arc::new(config), name)
                .map_err(|error| error.to_string())?;
        let mut tls = tokio_rustls::rustls::StreamOwned::new(connection, socket);
        std::io::Write::write_all(&mut tls, b"ping").map_err(|error| error.to_string())?;
        let mut answer = [0; 4];
        std::io::Read::read_exact(&mut tls, &mut answer).map_err(|error| error.to_string())
    });
    let bytes = |data: &[u8]| {
        data.iter()
            .map(|byte| format!("{byte} as Byte"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let origin = format!("https://127.0.0.1:{port}");
    let (root, certificate, private_key) = (bytes(root), bytes(certificate), bytes(private_key));
    let (stdout, _) = run_net_program(
        "std_net_tls_configuration_upgrade",
        zirk_runtime_core::permission_grant::ResourceScopes {
            network_connect: [format!("tcp://127.0.0.1:{port}"), origin.clone()].into(),
            network_listen: [format!("127.0.0.1:{listen}")].into(),
            ..Default::default()
        },
        &format!(
            r#"import {{ TCPStream }} from std.net::tcp;
import {{ TLSConfiguration, TLSListener, TLSStream }} from std.net::tls;
import {{ stdout }} from std.io;

fn exchange(stream: TLSStream, message: Array<Byte>): Void {{
    _ = stream.write_all(message);
    _ = stream.read(4);
    stdout.println("exchanged");
}}

fn upgrade(configuration: TLSConfiguration): Void {{
    mut ping: Array<Byte> = [112 as Byte, 105 as Byte, 110 as Byte, 103 as Byte];
    match TCPStream.connect("tcp://127.0.0.1:{port}") {{
        Error(error) => stdout.println(error);
        Ok(tcp) => match tcp.upgrade_tls_with_configuration("{origin}", configuration) {{
            Error(error) => stdout.println(error);
            Ok(tls) => exchange(tls, ping);
        }};
    }};
    match TCPStream.connect("tcp://127.0.0.1:{port}") {{
        Error(error) => stdout.println(error);
        Ok(tcp) => {{
            match tcp.upgrade_tls_with_configuration("https://127.0.0.1:1", configuration) {{
                Error(error) => stdout.println(error);
                Ok(_) => stdout.println("upgraded");
            }};
            mut roots: Array<Array<Byte>> = Array(0);
            mut protocols: Array<String> = ["h2"];
            match tcp.upgrade_tls("{origin}", roots, false, protocols) {{
                Error(error) => stdout.println(error);
                Ok(_) => stdout.println("upgraded");
            }};
        }}
    }};
}}

fn serve(configuration: TLSConfiguration): Void {{
    mut pong: Array<Byte> = [112 as Byte, 111 as Byte, 110 as Byte, 103 as Byte];
    match TLSListener.bind_with_configuration("tcp://127.0.0.1:{listen}", configuration) {{
        Error(error) => stdout.println(error);
        Ok(listener) => match listener.accept() {{
            Error(error) => stdout.println(error);
            Ok(stream) => exchange(stream, pong);
        }};
    }};
}}

fn main(): Void {{
    mut roots: Array<Array<Byte>> = [[{root}]];
    mut chain: Array<Array<Byte>> = [[{certificate}]];
    mut key: Array<Byte> = [{private_key}];
    match TLSConfiguration.create(roots: roots) {{
        Ok(configuration) => {{
            upgrade(configuration);
            serve(configuration);
        }}
        Error(error) => stdout.println(error);
    }};
    match TLSConfiguration.create(certificate_chain: chain, private_key: key) {{
        Ok(configuration) => serve(configuration);
        Error(error) => stdout.println(error);
    }};
}}
"#
        ),
    );
    assert_eq!(
        stdout,
        "exchanged\nPermissionDenied\nTlsHandshake\nInvalidServerIdentity\nexchanged\n"
    );
    client.join().unwrap().unwrap();
}

// The transport operations of the `std.net` chapter that no other test calls,
// against loopback peers. The program prints only the checks that fail.
#[cfg(unix)]
#[test]
fn bundled_std_net_chapter_transport_operations() {
    use std::io::{Read, Write};

    let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let tcp_address = tcp.local_addr().unwrap();
    let tcp_server = std::thread::spawn(move || {
        // One connection for `connect_to`, one for `connect_to_host`.
        let (mut stream, _) = tcp.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(60)))
            .unwrap();
        let mut request = [0; 4];
        stream.read_exact(&mut request).unwrap();
        stream.write_all(&request).unwrap();
        // The client's write-side shutdown ends this read.
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).unwrap();
        stream.write_all(b"z").unwrap();
        drop(stream);
        drop(tcp.accept().unwrap());
    });
    let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.set_read_timeout(Some(std::time::Duration::from_secs(60)))
        .unwrap();
    let udp_address = udp.local_addr().unwrap();
    let udp_server = std::thread::spawn(move || {
        let mut buffer = [0; 16];
        let (length, peer) = udp.recv_from(&mut buffer).unwrap();
        udp.send_to(&buffer[..length], peer).unwrap();
    });
    let free_tcp = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let free_udp = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let client = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
        let mut stream = loop {
            match std::net::TcpStream::connect(("127.0.0.1", free_tcp)) {
                Ok(stream) => break stream,
                Err(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(50))
                }
                Err(error) => panic!("the Zirk listener did not start: {error}"),
            }
        };
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(60)))
            .unwrap();
        stream.write_all(b"hi").unwrap();
        let mut reply = [0; 2];
        stream.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"hi");
    });
    let sockets = PathBuf::from("/tmp").join(format!("zk-net-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&sockets);
    std::fs::create_dir_all(&sockets).unwrap();
    let stale = sockets.join("stale.sock");
    // Dropping the listener leaves its socket entry behind.
    drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
    let live = sockets.join("live.sock");
    let loopback = if cfg!(target_os = "macos") {
        "lo0"
    } else {
        "lo"
    };
    let local = |path: &Path| format!("unix://{}", path.display());

    let (stdout, stderr) = run_net_program(
        "std_net_chapter_transport",
        zirk_runtime_core::permission_grant::ResourceScopes {
            network_connect: [format!("tcp://{tcp_address}")].into(),
            network_listen: [format!("127.0.0.1:{free_tcp}")].into(),
            network_udp_destinations: [format!("udp://{udp_address}")].into(),
            network_udp_listen: [format!("127.0.0.1:{free_udp}")].into(),
            network_udp_multicast_groups: [format!("239.1.2.3%{loopback}"), "239.1.2.4".into()]
                .into(),
            network_local_connect: [local(&live)].into(),
            network_local_listen: [local(&live), local(&stale)].into(),
            ..Default::default()
        },
        &format!(
            r#"import {{ HostPortAddress, IPAddress, SocketAddress }} from std.net::address;
import {{ TCPError, TCPListener, TCPReadResult, TCPStream }} from std.net::tcp;
import {{ UDPDatagram, UDPError, UDPSocket }} from std.net::udp;
import {{ LocalError, LocalListener, LocalReadResult, LocalStaleEndpointPolicy, LocalStream }} from std.net::local;
import {{ stdout }} from std.io;

fn check(label: String, ok: Boolean): Void {{
    if !ok {{ stdout.println("FAIL " + label); }}
}}

fn failed(label: String): Void {{
    stdout.println("FAIL " + label);
}}

fn tcp_next(stream: TCPStream, label: String, length: UInt64): Void {{
    match stream.read(16 as UInt64) {{
        TCPReadResult.Value(bytes) => check(label, bytes.length == length);
        _ => failed(label);
    }}
}}

fn tcp_client(address: SocketAddress): Void {{
    match TCPStream.connect_to(address) {{
        Ok(stream) => {{
            match stream.peer_address() {{
                Ok(peer) => check("peer", peer == "{tcp_address}");
                Error(error) => failed("peer");
            }}
            mut request: Array<Byte> = [1 as Byte, 2 as Byte, 3 as Byte, 4 as Byte];
            match stream.write(request) {{
                Ok(count) => check("write count", count == (4 as UInt64));
                Error(error) => failed("write");
            }}
            tcp_next(stream, "echo", 4 as UInt64);
            match stream.shutdown() {{
                Ok(_) => {{ }}
                Error(error) => failed("shutdown");
            }}
            tcp_next(stream, "after shutdown", 1 as UInt64);
            match stream.read(16 as UInt64) {{
                TCPReadResult.End => {{ }}
                _ => failed("end");
            }}
            match stream.close() {{ Ok(_) => {{ }} Error(error) => failed("close"); }}
            match stream.close() {{ Ok(_) => {{ }} Error(error) => failed("close twice"); }}
            match stream.read(1 as UInt64) {{
                TCPReadResult.Error(error) => check("closed", error == TCPError.Closed);
                _ => failed("closed");
            }}
        }}
        Error(error) => failed("connect_to");
    }}
}}

fn tcp_host(address: HostPortAddress): Void {{
    check("host", address.host() == "127.0.0.1");
    match TCPStream.connect_to_host(address) {{
        Ok(stream) => {{ _ = stream.close(); }}
        Error(error) => failed("connect_to_host");
    }}
}}

fn tcp_serve(address: SocketAddress): Void {{
    match TCPListener.bind_to(address) {{
        Ok(listener) => {{
            match listener.accept() {{
                Ok(stream) => {{
                    match stream.peer_address() {{
                        Ok(peer) => check("accepted peer", peer.starts_with("127.0.0.1:"));
                        Error(error) => failed("accepted peer");
                    }}
                    match stream.read(2 as UInt64) {{
                        TCPReadResult.Value(bytes) => match stream.write_all(bytes) {{
                            Ok(_) => {{ }}
                            Error(error) => failed("reply");
                        }};
                        _ => failed("request");
                    }}
                    _ = stream.close();
                }}
                Error(error) => failed("accept");
            }}
            match listener.close() {{ Ok(_) => {{ }} Error(error) => failed("listener close"); }}
        }}
        Error(error) => failed("bind_to");
    }}
}}

fn udp_exchange(peer: SocketAddress): Void {{
    match UDPSocket.connect_to(peer) {{
        Ok(socket) => {{
            mut ping: Array<Byte> = [7 as Byte, 8 as Byte];
            match socket.send(ping) {{
                Ok(count) => check("udp sent", count == (2 as UInt64));
                Error(error) => failed("udp send");
            }}
            match socket.receive_from(16 as UInt64) {{
                Ok(datagram) => check("udp datagram", datagram.bytes().length == (2 as UInt64) && datagram.peer() == "udp://{udp_address}");
                Error(error) => failed("udp receive_from");
            }}
            match socket.close() {{ Ok(_) => {{ }} Error(error) => failed("udp close"); }}
        }}
        Error(error) => failed("udp connect_to");
    }}
}}

fn udp_bound(address: SocketAddress): Void {{
    match UDPSocket.bind_to(address) {{
        Ok(socket) => {{
            mut ping: Array<Byte> = [1 as Byte];
            match socket.send_to(ping, "udp://127.0.0.1:9") {{
                Ok(_) => failed("unapproved destination");
                Error(error) => check("udp denied", error == UDPError.PermissionDenied);
            }}
            match socket.join_multicast_on(group("239.1.2.3"), "{loopback}") {{
                Ok(_) => {{ }}
                Error(error) => failed("join_multicast_on");
            }}
            match socket.leave_multicast_on(group("239.1.2.3"), "{loopback}") {{
                Ok(_) => {{ }}
                Error(error) => failed("leave_multicast_on");
            }}
            match socket.join_multicast("239.1.2.4") {{
                Ok(_) => match socket.leave_multicast("239.1.2.4") {{
                    Ok(_) => {{ }}
                    Error(error) => failed("leave_multicast");
                }};
                // A host without a multicast route refuses the membership.
                Error(error) => {{ }}
            }}
            _ = socket.close();
        }}
        Error(error) => failed("udp bind_to");
    }}
}}

fn group(text: String): IPAddress {{
    return match IPAddress.parse(text) {{
        Ok(address) => address;
        Error(error) => group("239.1.2.3");
    }};
}}

fn local_round(listener: LocalListener, client: LocalStream): Void {{
    match listener.accept() {{
        Ok(server) => {{
            mut ping: Array<Byte> = [5 as Byte, 6 as Byte, 7 as Byte];
            match client.write_all(ping) {{ Ok(_) => {{ }} Error(error) => failed("local write_all"); }}
            match server.read(16 as UInt64) {{
                LocalReadResult.Value(bytes) => check("local read", bytes.length == (3 as UInt64) && bytes[0] == (5 as Byte));
                _ => failed("local read");
            }}
            match server.write(ping) {{
                Ok(count) => check("local write", count == (3 as UInt64));
                Error(error) => failed("local write");
            }}
            match server.shutdown() {{ Ok(_) => {{ }} Error(error) => failed("local shutdown"); }}
            match client.read(16 as UInt64) {{
                LocalReadResult.Value(bytes) => check("local reply", bytes.length == (3 as UInt64));
                _ => failed("local reply");
            }}
            match client.read(16 as UInt64) {{
                LocalReadResult.End => {{ }}
                _ => failed("local end");
            }}
            _ = server.close();
        }}
        Error(error) => failed("local accept");
    }}
    _ = client.close();
}}

fn local_live(): Void {{
    match LocalListener.bind("{live}", LocalStaleEndpointPolicy.RejectExisting) {{
        Ok(listener) => {{
            match LocalStream.connect("{live}") {{
                Ok(client) => local_round(listener, client);
                Error(error) => failed("local connect");
            }}
            match listener.close() {{ Ok(_) => {{ }} Error(error) => failed("local listener close"); }}
        }}
        Error(error) => failed("local bind");
    }}
}}

fn local_stale(): Void {{
    match LocalListener.bind("{stale}", LocalStaleEndpointPolicy.RejectExisting) {{
        Ok(listener) => failed("stale entry accepted");
        Error(error) => {{ }}
    }}
    match LocalListener.bind("{stale}", LocalStaleEndpointPolicy.RemoveStaleSocket) {{
        Ok(listener) => {{ _ = listener.close(); }}
        Error(error) => failed("stale entry kept");
    }}
}}

fn main(): Void {{
    match SocketAddress.parse("127.0.0.1", {tcp_port} as UInt16) {{
        Ok(address) => tcp_client(address);
        Error(error) => failed("tcp address");
    }}
    match HostPortAddress.parse("127.0.0.1", {tcp_port} as UInt16) {{
        Ok(address) => tcp_host(address);
        Error(error) => failed("host address");
    }}
    match SocketAddress.parse("127.0.0.1", {free_tcp} as UInt16) {{
        Ok(address) => tcp_serve(address);
        Error(error) => failed("listen address");
    }}
    match SocketAddress.parse("127.0.0.1", {udp_port} as UInt16) {{
        Ok(address) => udp_exchange(address);
        Error(error) => failed("udp address");
    }}
    match SocketAddress.parse("127.0.0.1", {free_udp} as UInt16) {{
        Ok(address) => udp_bound(address);
        Error(error) => failed("udp listen address");
    }}
    local_live();
    local_stale();
    stdout.println("transport checked");
}}
"#,
            tcp_port = tcp_address.port(),
            udp_port = udp_address.port(),
            live = local(&live),
            stale = local(&stale),
        ),
    );
    let removed = !live.exists() && !stale.exists();
    let _ = std::fs::remove_dir_all(&sockets);
    assert_eq!(stdout, "transport checked\n", "{stderr}");
    assert!(removed, "a closed listener removes its socket entry");
    tcp_server.join().unwrap();
    udp_server.join().unwrap();
    client.join().unwrap();
}

// A DNS-over-TLS fixture answering hand-built messages: what each record type
// gives a program, from the query method to the record's members.
#[cfg(unix)]
#[test]
fn bundled_std_net_chapter_dns_records() {
    use std::io::{Read, Write};

    fn wire_name(name: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        for label in name.split('.').filter(|label| !label.is_empty()) {
            bytes.push(label.len() as u8);
            bytes.extend_from_slice(label.as_bytes());
        }
        bytes.push(0);
        bytes
    }
    fn answer(query: &[u8]) -> Vec<u8> {
        let mut at = 12;
        let mut labels = Vec::new();
        while query[at] != 0 {
            let length = usize::from(query[at]);
            labels.push(String::from_utf8_lossy(&query[at + 1..at + 1 + length]).to_lowercase());
            at += 1 + length;
        }
        let kind = u16::from_be_bytes([query[at + 1], query[at + 2]]);
        let question = &query[12..at + 5];
        let name = labels.join(".");
        let data: Vec<Vec<u8>> = match (name.as_str(), kind) {
            ("records.test", 1) => vec![vec![192, 0, 2, 1], vec![192, 0, 2, 2]],
            ("records.test", 28) => vec![
                std::net::Ipv6Addr::from([0x2001, 0xdb8, 0, 0, 0, 0, 0, 1])
                    .octets()
                    .to_vec(),
            ],
            ("records.test", 5) => vec![wire_name("target.test")],
            ("records.test", 15) => vec![[vec![0, 10], wire_name("mail.test")].concat()],
            ("records.test", 16) => vec![b"\x03one\x03two".to_vec()],
            ("records.test", 33) => {
                vec![[vec![0, 1, 0, 2, 0x1f, 0x90], wire_name("srv.test")].concat()]
            }
            ("1.2.0.192.in-addr.arpa", 12) => vec![wire_name("records.test")],
            // A globally routable answer is required of a connection.
            ("loop.test", 1) => vec![vec![127, 0, 0, 1]],
            _ => Vec::new(),
        };
        let code = if name == "absent.test" { 0x83 } else { 0x80 };
        let mut reply = vec![query[0], query[1], 0x81, code, 0, 1];
        reply.extend_from_slice(&(data.len() as u16).to_be_bytes());
        reply.extend_from_slice(&[0, 0, 0, 0]);
        reply.extend_from_slice(question);
        for record in data {
            reply.extend_from_slice(&[0xc0, 0x0c]);
            reply.extend_from_slice(&kind.to_be_bytes());
            reply.extend_from_slice(&[0, 1, 0, 0, 0, 120]);
            reply.extend_from_slice(&(record.len() as u16).to_be_bytes());
            reply.extend_from_slice(&record);
        }
        reply
    }

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
    let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
    let config = std::sync::Arc::new(
        tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                    certificate.to_vec(),
                )],
                tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(private_key.to_vec())
                    .unwrap(),
            )
            .unwrap(),
    );
    std::thread::spawn(move || {
        while let Ok((socket, _)) = listener.accept() {
            let connection = tokio_rustls::rustls::ServerConnection::new(config.clone()).unwrap();
            std::thread::spawn(move || {
                let _ = socket.set_read_timeout(Some(std::time::Duration::from_secs(60)));
                let mut tls = tokio_rustls::rustls::StreamOwned::new(connection, socket);
                let mut length = [0; 2];
                while tls.read_exact(&mut length).is_ok() {
                    let mut query = vec![0; usize::from(u16::from_be_bytes(length))];
                    if tls.read_exact(&mut query).is_err() {
                        break;
                    }
                    let reply = answer(&query);
                    let mut framed = (reply.len() as u16).to_be_bytes().to_vec();
                    framed.extend_from_slice(&reply);
                    if tls.write_all(&framed).is_err() {
                        break;
                    }
                }
            });
        }
    });
    let root = include_bytes!("../../zirk-runtime/testdata/tls-loopback-root.der")
        .iter()
        .map(|byte| format!("{byte} as Byte"))
        .collect::<Vec<_>>()
        .join(", ");
    let (stdout, stderr) = run_net_program(
        "std_net_chapter_dns",
        zirk_runtime_core::permission_grant::ResourceScopes {
            network_connect: [
                "dns://records.test".to_owned(),
                "dns://absent.test".to_owned(),
                "dns://bare.test".to_owned(),
                "dns://1.2.0.192.in-addr.arpa".to_owned(),
                "tcp://loop.test:80".to_owned(),
                format!("tls://127.0.0.1:{port}"),
            ]
            .into(),
            ..Default::default()
        },
        &format!(
            r#"import {{ DNSQueryError, DNSResolver, DNSSECPolicy, DNSSECStatus }} from std.net::dns;
import {{ IPAddress, SocketAddress }} from std.net::address;
import {{ TCPError, TCPStream }} from std.net::tcp;
import {{ stdout }} from std.io;

fn check(label: String, ok: Boolean): Void {{
    if !ok {{ stdout.println("FAIL " + label); }}
}}

fn failed(label: String): Void {{
    stdout.println("FAIL " + label);
}}

fn addresses(resolver: DNSResolver): Void {{
    match resolver.query_a("records.test") {{
        Ok(answer) => {{
            mut text: String = "";
            for entry in answer.records() {{ text = text + entry.as_string() + " "; }}
            check("a", text == "192.0.2.1 192.0.2.2 ");
            check("ttl", answer.ttl() > (0 as UInt32) && answer.ttl() <= (120 as UInt32));
            check("unchecked", answer.dnssec() == DNSSECStatus.Unchecked);
        }}
        Error(error) => failed("a");
    }}
    match resolver.query_aaaa("records.test") {{
        Ok(answer) => {{
            for entry in answer.records() {{ check("aaaa", entry.as_string() == "2001:db8::1"); }}
            check("aaaa count", answer.records().length == (1 as UInt64));
        }}
        Error(error) => failed("aaaa");
    }}
}}

fn names(resolver: DNSResolver): Void {{
    match resolver.query_cname("records.test") {{
        Ok(answer) => {{
            for entry in answer.records() {{ check("cname", entry.starts_with("target.test")); }}
            check("cname count", answer.records().length == (1 as UInt64));
        }}
        Error(error) => failed("cname");
    }}
    match IPAddress.parse("192.0.2.1") {{
        Ok(address) => match resolver.reverse(address) {{
            Ok(answer) => {{
                for entry in answer.records() {{ check("reverse", entry.starts_with("records.test")); }}
                check("reverse count", answer.records().length == (1 as UInt64));
            }}
            Error(error) => failed("reverse");
        }};
        Error(error) => failed("address");
    }}
}}

fn others(resolver: DNSResolver): Void {{
    match resolver.query_mx("records.test") {{
        Ok(answer) => {{
            for entry in answer.records() {{
                check("mx", entry.preference() == (10 as UInt16) && entry.exchange().starts_with("mail.test"));
            }}
            check("mx count", answer.records().length == (1 as UInt64));
        }}
        Error(error) => failed("mx");
    }}
    match resolver.query_txt("records.test") {{
        Ok(answer) => {{
            for entry in answer.records() {{
                check("txt strings", entry.strings().length == (2 as UInt64));
                match entry.text() {{
                    Ok(text) => check("txt text", text == "onetwo");
                    Error(error) => failed("txt text");
                }}
            }}
            check("txt count", answer.records().length == (1 as UInt64));
        }}
        Error(error) => failed("txt");
    }}
    match resolver.query_srv("records.test") {{
        Ok(answer) => {{
            for entry in answer.records() {{
                check("srv", entry.priority() == (1 as UInt16) && entry.weight() == (2 as UInt16) && entry.port() == (8080 as UInt16) && entry.target().starts_with("srv.test"));
            }}
            check("srv count", answer.records().length == (1 as UInt64));
        }}
        Error(error) => failed("srv");
    }}
}}

fn absence(resolver: DNSResolver): Void {{
    match resolver.query_a("absent.test") {{
        Ok(_) => failed("absent");
        Error(error) => check("name not found", error == DNSQueryError.NameNotFound);
    }}
    match resolver.query_a("bare.test") {{
        Ok(answer) => check("no such type", answer.records().length == (0 as UInt64));
        Error(error) => failed("bare");
    }}
    // The resolver claims validation; an unsigned answer is never `Secure`.
    match resolver.with_dnssec(DNSSECPolicy.Require).query_a("records.test") {{
        Ok(_) => failed("require accepted an unsigned answer");
        Error(error) => {{ }}
    }}
    match TCPStream.connect_with_resolver("tcp://loop.test:80", resolver) {{
        Ok(_) => failed("loopback answer connected");
        Error(error) => check("loopback refused", error == TCPError.AddressNotAllowed);
    }}
}}

fn run(address: IPAddress): Void {{
    match DNSResolver.over_tls(SocketAddress(address, {port} as UInt16), "localhost") {{
        Ok(plain) => {{
            mut root: Array<Byte> = [{root}];
            inmut resolver = plain.trusting(root);
            addresses(resolver);
            names(resolver);
            others(resolver);
            absence(resolver);
        }}
        Error(error) => failed("over_tls");
    }}
}}

fn main(): Void {{
    match IPAddress.parse("127.0.0.1") {{
        Ok(address) => run(address);
        Error(error) => failed("ip");
    }}
    stdout.println("records checked");
}}
"#
        ),
    );
    assert_eq!(stdout, "records checked\n", "{stderr}");
}

// The client operations of the `std.http` chapter that no other test calls,
// against a loopback server that answers each request with what it received.
#[cfg(unix)]
#[test]
fn bundled_std_http_chapter_client_operations() {
    use std::io::{BufRead, BufReader, Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        while let Ok((socket, _)) = listener.accept() {
            std::thread::spawn(move || {
                let _ = socket.set_read_timeout(Some(std::time::Duration::from_secs(60)));
                let mut reader = BufReader::new(socket);
                let line = |reader: &mut BufReader<std::net::TcpStream>| {
                    let mut text = String::new();
                    reader.read_line(&mut text).unwrap();
                    text.trim_end().to_owned()
                };
                let request = line(&mut reader);
                let mut parts = request.split(' ');
                let method = parts.next().unwrap_or_default().to_owned();
                let target = parts.next().unwrap_or_default().to_owned();
                if method.is_empty() {
                    return;
                }
                let mut fields = std::collections::HashMap::new();
                loop {
                    let field = line(&mut reader);
                    if field.is_empty() {
                        break;
                    }
                    let (name, value) = field.split_once(':').unwrap();
                    fields.insert(name.to_lowercase(), value.trim().to_owned());
                }
                let mut body = Vec::new();
                if fields
                    .get("transfer-encoding")
                    .is_some_and(|v| v == "chunked")
                {
                    loop {
                        let length = usize::from_str_radix(&line(&mut reader), 16).unwrap();
                        let mut chunk = vec![0; length + 2];
                        reader.read_exact(&mut chunk).unwrap();
                        if length == 0 {
                            break;
                        }
                        body.extend_from_slice(&chunk[..length]);
                    }
                } else if let Some(length) = fields.get("content-length") {
                    body = vec![0; length.parse().unwrap()];
                    reader.read_exact(&mut body).unwrap();
                }
                let body = String::from_utf8_lossy(&body).into_owned();
                let form = body.contains("Content-Disposition");
                let (status, extra, reply) = match target.as_str() {
                    "/redirect" => ("302 Found", "Location: /echo\r\n", String::new()),
                    "/see-other" => ("303 See Other", "Location: /echo\r\n", String::new()),
                    _ => (
                        "200 OK",
                        "",
                        format!(
                            "{method} {target} [{}] {}",
                            fields.get("x-probe").cloned().unwrap_or_default(),
                            if form { "multipart".to_owned() } else { body }
                        ),
                    ),
                };
                let _ = write!(
                    reader.get_mut(),
                    "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            });
        }
    });
    let origin = format!("http://{address}");
    let (stdout, stderr) = run_net_program(
        "std_http_chapter_client",
        zirk_runtime_core::permission_grant::ResourceScopes {
            network_connect: [origin.clone(), "http://origin.test:80".to_owned()].into(),
            ..Default::default()
        },
        &format!(
            r#"import {{ HTTP, HTTPClient, HTTPError, HTTPFormData, HTTPHeaders, HTTPIndirectResult, HTTPMethod, HTTPMultipartBuilder, HTTPProxy, HTTPRedirectPolicy, HTTPRedirectResult, HTTPResponse, HTTPStatus, URL }} from std.http;
import {{ stdout }} from std.io;

fn check(label: String, ok: Boolean): Void {{
    if !ok {{ stdout.println("FAIL " + label); }}
}}

fn failed(label: String): Void {{
    stdout.println("FAIL " + label);
}}

fn expect(label: String, result: Result<HTTPResponse, HTTPError>, body: String): Void {{
    match result {{
        Ok(response) => {{
            match response.text() {{
                Ok(text) => check(label + ": " + text, text == body);
                Error(error) => failed(label);
            }}
            _ = response.close();
        }}
        Error(error) => failed(label + ": " + error.to_string());
    }}
}}

fn chunks(index: UInt64): Array<Byte> {{
    if index == (0 as UInt64) {{ return [97 as Byte, 98 as Byte]; }}
    if index == (1 as UInt64) {{ return [99 as Byte]; }}
    return Array(0);
}}

fn probe_headers(): HTTPHeaders {{
    inmut headers = HTTPHeaders.create();
    _ = headers.add("x-probe", "yes");
    return headers;
}}

fn uploads(url: URL): Void {{
    mut bytes: Array<Byte> = [104 as Byte, 105 as Byte];
    expect("post_bytes", HTTP.post_bytes(url, bytes), "POST /echo [] hi");
    inmut form = HTTPFormData.create();
    _ = form.add("q", "a b");
    _ = form.add("q", "c+d");
    match form.encode_urlencoded() {{
        Ok(encoded) => check("encoded", encoded.length == (13 as UInt64));
        Error(error) => failed("encode");
    }}
    check("form get", (form.get("q") ?? "") == "a b" && form.get_all("q").length == (2 as UInt64));
    expect("post_form", HTTP.post_form(url, form), "POST /echo [] q=a+b&q=c%2Bd");
    inmut multipart = HTTPMultipartBuilder.create();
    match multipart.add("file", bytes, "a.txt", "text/plain") {{
        Ok(_) => expect("post_multipart", HTTP.post_multipart(url, multipart, "boundary-1"), "POST /echo [] multipart");
        Error(error) => failed("multipart add");
    }}
    expect("request_stream", HTTP.request_stream(HTTPMethod.Put, url, probe_headers(), chunks), "PUT /echo [yes] abc");
    expect("post_stream", HTTP.post_stream(url, HTTPHeaders.create(), chunks), "POST /echo [] abc");
    expect("request_named", HTTP.request_named("M-SEARCH", url, bytes, probe_headers()), "M-SEARCH /echo [yes] hi");
    match HTTP.get_stream_with_headers(url, probe_headers()) {{
        // Asking a streaming response for its stream leaves the body unread.
        Ok(response) => expect("get_stream_with_headers", response.stream(), "GET /echo [yes] ");
        Error(error) => failed("get_stream_with_headers");
    }}
}}

fn indirect(url: URL): Void {{
    match HTTP.get(url) {{
        Ok(response) => {{
            check("303", response.status_code() == 303);
            match response.indirect_result_url(url) {{
                Ok(result) => match result {{
                    HTTPIndirectResult.Redirect(next) => check("indirect", next.path() == "/echo");
                    HTTPIndirectResult.Direct => failed("indirect direct");
                }};
                Error(error) => failed("indirect error");
            }}
            _ = response.close();
        }}
        Error(error) => failed("see other");
    }}
}}

fn redirects(client: HTTPClient, url: URL): Void {{
    mut empty: Array<Byte> = [];
    match client.request_following(HTTPMethod.Get, url, empty, HTTPHeaders.create(), HTTPRedirectPolicy.Never) {{
        Ok(response) => {{
            check("never follows", response.status_code() == 302);
            _ = response.close();
        }}
        Error(error) => failed("never");
    }}
    expect("request_following", client.request_following(HTTPMethod.Get, url, empty, HTTPHeaders.create(), HTTPRedirectPolicy.SameOrigin), "GET /echo [] ");
    match client.request_following_with_history(HTTPMethod.Get, url, empty, HTTPHeaders.create(), HTTPRedirectPolicy.Follow) {{
        Ok(result) => {{
            check("history", result.history().length == (1 as UInt64));
            for hop in result.history() {{ check("hop " + hop, hop.starts_with("GET 302 ")); }}
            check("history json", result.history_json().starts_with("["));
            inmut response = result.response();
            check("final status", response.status_code() == 200);
            _ = response.close();
        }}
        Error(error) => failed("with history");
    }}
}}

fn consumed(url: URL): Void {{
    match HTTP.get(url) {{
        Ok(response) => {{
            _ = response.bytes();
            match response.text() {{
                Ok(_) => failed("consumed twice");
                Error(error) => check("body consumed", error == HTTPError.BodyConsumed);
            }}
        }}
        Error(error) => failed("get");
    }}
}}

fn proxied(client: HTTPClient, url: URL): Void {{
    mut empty: Array<Byte> = [];
    expect("proxy", client.request(HTTPMethod.Get, url, empty, HTTPHeaders.create()), "GET http://origin.test/echo [] ");
    _ = client.close();
}}

fn through(proxy_url: URL, target: URL): Void {{
    match HTTPProxy.create(proxy_url) {{
        Ok(proxy) => {{
            check("proxy address", proxy.address().as_string() == proxy_url.as_string());
            match HTTPClient.create_with_proxy(proxy) {{
                Ok(client) => proxied(client, target);
                Error(error) => failed("create_with_proxy");
            }}
        }}
        Error(error) => failed("proxy");
    }}
}}

fn properties(): Void {{
    check("status classes", HTTPStatus.Continue.is_informational && HTTPStatus.Ok.is_success && HTTPStatus.Found.is_redirect && HTTPStatus.NotFound.is_client_error && HTTPStatus.BadGateway.is_server_error && !HTTPStatus.Ok.is_server_error);
    check("query", HTTPMethod.Query.is_safe && HTTPMethod.Query.is_idempotent);
    check("post", !HTTPMethod.Post.is_safe && !HTTPMethod.Post.is_idempotent);
    check("method name", HTTP.method_name(HTTPMethod.Query) == "QUERY");
}}

fn parsed(text: String): URL? {{
    return match URL.parse(text) {{
        Ok(url) => url;
        Error(error) => null;
    }};
}}

fn run(echo: URL, redirect: URL, see_other: URL, proxy: URL, target: URL): Void {{
    uploads(echo);
    indirect(see_other);
    consumed(echo);
    match HTTPClient.create() {{
        Ok(client) => {{
            redirects(client, redirect);
            _ = client.close();
        }}
        Error(error) => failed("client");
    }}
    through(proxy, target);
}}

fn with_urls(echo: URL, redirect: URL, see_other: URL): Void {{
    match URL.parse("{origin}") {{
        Ok(proxy) => match URL.parse("http://origin.test/echo") {{
            Ok(target) => run(echo, redirect, see_other, proxy, target);
            Error(error) => failed("target");
        }};
        Error(error) => failed("proxy url");
    }}
}}

fn main(): Void {{
    properties();
    match URL.parse("{origin}/echo") {{
        Ok(echo) => match URL.parse("{origin}/redirect") {{
            Ok(redirect) => match URL.parse("{origin}/see-other") {{
                Ok(see_other) => with_urls(echo, redirect, see_other);
                Error(error) => failed("url");
            }};
            Error(error) => failed("url");
        }};
        Error(error) => failed("url");
    }}
    stdout.println("client checked");
}}
"#
        ),
    );
    assert_eq!(stdout, "client checked\n", "{stderr}");
}

#[test]
fn printing_a_value_that_holds_a_record_is_reported() {
    let source = corpus("invalid").join("record_text_in_containers.zrk");
    let output = zirk("check", &source, "record_text_in_containers", &[]);
    assert_ne!(output.status, 0);
    assert_eq!(
        output.stderr.matches("cannot be printed").count(),
        4,
        "{}",
        output.stderr
    );
    assert!(!output.stderr.contains("panicked at"), "{}", output.stderr);
}

#[test]
fn concurrent_clones_and_drains_survive_collection_at_every_allocation() {
    let output = zirk_with_env(
        include_str!("corpus/valid/concurrent_clone_and_drain.zrk"),
        "gc_concurrent_clone_and_drain",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(normalize(&output.stdout), "950 1090\n270\n");
}

#[test]
fn union_values_survive_collection_wherever_they_are_stored() {
    let output = zirk_with_env(
        include_str!("corpus/valid/union_storage_under_collection.zrk"),
        "gc_union_storage",
        &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
    );
    assert_eq!(output.status, 0, "stderr:\n{}", output.stderr);
    assert_eq!(
        normalize(&output.stdout),
        include_str!("corpus/valid/union_storage_under_collection.out")
    );
}

/// A narrow value handed to the runtime or returned by it is extended to the
/// width the C convention asks for, whatever the upper bits of the register it
/// was computed in held.
#[test]
fn narrow_values_keep_their_value_across_the_runtime() {
    let source = r#"
import { stdout } from std.io;

mut i8s: Array<Int8> = [-5, 120];
mut i16s: Array<Int16> = [-500, 32000];
mut u8s: Array<UInt8> = [5, 200];
mut u16s: Array<UInt16> = [5, 60000];
mut flags: Array<Boolean> = [true, false];
stdout.println(i8s[0]);
stdout.println(i16s[0]);
stdout.println(~u8s[0]);
stdout.println(~u16s[0]);
stdout.println(!flags[0]);
stdout.println("{i8s[0]} {i16s[0]} {~u8s[0]} {~u16s[0]} {!flags[1]} {~i8s[1]}");
"#;
    let expected = "-5\n-500\n250\n65530\nfalse\n-5 -500 250 65530 true -121\n";
    let dir = workspace("narrow_values");
    write_entry(dir.join("narrow.zrk"), source).expect("write the program");
    for mode in [
        &["run", "narrow.zrk"][..],
        &["run", "narrow.zrk", "--release"],
    ] {
        let output = TestCommand::new(compiler())
            .args(mode)
            .current_dir(&dir)
            .output()
            .expect("run the compiler");
        assert_eq!(
            normalize(&String::from_utf8_lossy(&output.stdout)),
            expected,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// An optimized build hands the stack limit from one recursive activation to
/// the next; exhaustion is still an error that can be caught, on the root stack
/// and on a task's, for a function that calls itself and for two that call each
/// other.
#[test]
fn optimized_recursion_still_reports_stack_exhaustion() {
    let source = r#"
import { stdout } from std.io;

fn down(n: Int64): Int64 { return down(n + 1) + 1; }
fn ping(n: Int64): Int64 { return pong(n + 1) + 1; }
fn pong(n: Int64): Int64 { return ping(n + 1) + 1; }

fn both(label: String): Void {
    try {
        stdout.println(down(0));
    } catch StackOverflowError(e) {
        stdout.println("{label} self");
    }
    try {
        stdout.println(ping(0));
    } catch StackOverflowError(e) {
        stdout.println("{label} mutual");
    }
}

both("root");
concurrent {
    spawn both("task");
}
both("after");
"#;
    let dir = workspace("optimized_stack_exhaustion");
    write_entry(dir.join("stack.zrk"), source).expect("write the program");
    let output = TestCommand::new(compiler())
        .args(["run", "stack.zrk", "--release"])
        .current_dir(&dir)
        .output()
        .expect("run the compiler");
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "root self\nroot mutual\ntask self\ntask mutual\nafter self\nafter mutual\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Loops whose checks an optimized build takes out ahead of them report the
/// same failure, after the same writes, as the build that checks every turn.
#[test]
fn versioned_loops_fail_where_checked_loops_fail() {
    let source = r#"
import { stdout } from std.io;

fn fresh(length: Int64): Array<Int64> {
    inmut a: Array<Int64> = Array(length);
    for mut i: Int64 = 0; i < length; i++ { a[i] = i % 7 + 1; }
    return a;
}

fn digest(a: Array<Int64>): Int64 {
    mut d: Int64 = 0;
    for mut i: Int64 = 0; i < a.length; i++ { d = (d % 1000003) * 31 + a[i]; }
    return d;
}

fn shift(to: Array<Int64>, source: Array<Int64>, start: Int64, count: Int64, factor: Int64): Void {
    for mut i: Int64 = 0; i < count; i++ {
        to[i] = source[start + i] * factor + to[i];
    }
}

fn carried(to: Array<Int64>, count: Int64): Void {
    for mut i: Int64 = 1; i < count; i++ {
        to[i] = to[i - 1] + to[i];
    }
}

fn below(to: Array<Int64>, start: Int64, limit: Int64, base: Int64): Void {
    mut i: Int64 = start;
    while i < limit {
        to[i - base] = to[i - base] + 1;
        i++;
    }
}

fn up_to(to: Array<Int64>, start: Int64, limit: Int64, base: Int64): Void {
    mut i: Int64 = start;
    while i <= limit {
        to[i - base] = to[i - base] + 1;
        i++;
    }
}

fn run_at_the_edge(start: Int64, limit: Int64, base: Int64): Void {
    inmut a: Array<Int64> = fresh(50);
    try {
        below(a, start, limit, base);
        stdout.println("below {digest(a)}");
    } catch IndexOutOfBoundsError(e) {
        stdout.println("below {e.code()} {digest(a)}");
    } catch ArithmeticOverflowError(e) {
        stdout.println("below {e.code()} {digest(a)}");
    }
    inmut b: Array<Int64> = fresh(50);
    try {
        up_to(b, start, limit, base);
        stdout.println("up to {digest(b)}");
    } catch IndexOutOfBoundsError(e) {
        stdout.println("up to {e.code()} {digest(b)}");
    } catch ArithmeticOverflowError(e) {
        stdout.println("up to {e.code()} {digest(b)}");
    }
}

/// The bound of the index holds only for the length as `Int8` keeps it.
fn wrapped(to: Array<Int64>, source: Array<Int64>, count: Int64): Void {
    for mut i: Int64 = 0; i < count; i++ {
        to[i - ((source.length as Int8) as Int64) + 200] = 1;
    }
}

fn negate(to: Array<Boolean>, source: Array<Boolean>, count: Int64): Void {
    for mut i: Int64 = 0; i < count; i++ {
        to[i] = !source[i];
    }
}

fn through(to: Array<Int64>, start: Int64, last: Int64): Void {
    mut i: Int64 = start;
    while i <= last {
        to[i] = to[i] + 1;
        i++;
    }
}

fn ranged(to: Array<Int64>, scale: Int64, count: Int64): Void {
    inmut zero: Int64 = 0;
    for i in {zero}..{count} {
        to[i] = i * scale;
    }
}

fn stride_below(to: Array<Int64>, start: Int64, limit: Int64, base: Int64, step: Int64): Void {
    mut i: Int64 = start;
    while i < limit {
        to[i - base] = to[i - base] + 1;
        i = i + step;
    }
}

fn stride_up_to(to: Array<Int64>, start: Int64, limit: Int64, base: Int64, step: Int64): Void {
    for mut i: Int64 = start; i <= limit; i += step {
        to[i - base] = to[i - base] + 1;
    }
}

fn stride(label: Int64, start: Int64, limit: Int64, base: Int64, step: Int64): Void {
    inmut a: Array<Int64> = fresh(1000);
    try {
        stride_below(a, start, limit, base, step);
        stdout.println("stride below {label} {digest(a)}");
    } catch IndexOutOfBoundsError(e) {
        stdout.println("stride below {label} {e.code()} {digest(a)}");
    } catch ArithmeticOverflowError(e) {
        stdout.println("stride below {label} {e.code()} {digest(a)}");
    }
    inmut b: Array<Int64> = fresh(1000);
    try {
        stride_up_to(b, start, limit, base, step);
        stdout.println("stride up to {label} {digest(b)}");
    } catch IndexOutOfBoundsError(e) {
        stdout.println("stride up to {label} {e.code()} {digest(b)}");
    } catch ArithmeticOverflowError(e) {
        stdout.println("stride up to {label} {e.code()} {digest(b)}");
    }
}

fn report(label: String, a: Array<Int64>, b: Array<Int64>, start: Int64, count: Int64, factor: Int64): Void {
    try {
        shift(a, b, start, count, factor);
        stdout.println("{label} {digest(a)}");
    } catch IndexOutOfBoundsError(e) {
        stdout.println("{label} {e.code()} {digest(a)}");
    } catch ArithmeticOverflowError(e) {
        stdout.println("{label} {e.code()} {digest(a)}");
    }
}

fn run_through(a: Array<Int64>, start: Int64, last: Int64): Void {
    try {
        through(a, start, last);
        stdout.println("through {digest(a)}");
    } catch IndexOutOfBoundsError(e) {
        stdout.println("through {e.code()} {digest(a)}");
    }
}

fn run_ranged(a: Array<Int64>, scale: Int64, count: Int64): Void {
    try {
        ranged(a, scale, count);
        stdout.println("ranged {digest(a)}");
    } catch IndexOutOfBoundsError(e) {
        stdout.println("ranged {e.code()} {digest(a)}");
    } catch ArithmeticOverflowError(e) {
        stdout.println("ranged {e.code()} {digest(a)}");
    }
}

fn sum64(a: Array<Float64>, n: Int64, start: Float64): Void {
    mut s: Float64 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s + a[i];
            i++;
        }
    } catch FloatNanError(e) {
        stdout.println("sum64 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("sum64 {s}");
}
fn less64(a: Array<Float64>, n: Int64, start: Float64): Void {
    mut s: Float64 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s - a[i];
            i++;
        }
    } catch FloatNanError(e) {
        stdout.println("less64 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("less64 {s}");
}
fn dot64(a: Array<Float64>, b: Array<Float64>, n: Int64, start: Float64): Void {
    mut s: Float64 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s + a[i] * b[i];
            i++;
        }
    } catch FloatNanError(e) {
        stdout.println("dot64 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("dot64 {s}");
}
fn product64(a: Array<Float64>, n: Int64, start: Float64): Void {
    mut s: Float64 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s * a[i];
            i++;
        }
    } catch FloatNanError(e) {
        stdout.println("product64 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("product64 {s}");
}
fn sum32(a: Array<Float32>, n: Int64, start: Float32): Void {
    mut s: Float32 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s + a[i];
            i++;
        }
    } catch FloatNanError(e) {
        stdout.println("sum32 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("sum32 {s}");
}
fn less32(a: Array<Float32>, n: Int64, start: Float32): Void {
    mut s: Float32 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s - a[i];
            i++;
        }
    } catch FloatNanError(e) {
        stdout.println("less32 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("less32 {s}");
}
fn dot32(a: Array<Float32>, b: Array<Float32>, n: Int64, start: Float32): Void {
    mut s: Float32 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s + a[i] * b[i];
            i++;
        }
    } catch FloatNanError(e) {
        stdout.println("dot32 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("dot32 {s}");
}
fn product32(a: Array<Float32>, n: Int64, start: Float32): Void {
    mut s: Float32 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s * a[i];
            i++;
        }
    } catch FloatNanError(e) {
        stdout.println("product32 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("product32 {s}");
}
fn total64(a: Array<Int64>, n: Int64, start: Int64): Void {
    mut s: Int64 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s + a[i];
            i++;
        }
    } catch ArithmeticOverflowError(e) {
        stdout.println("total64 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("total64 {s}");
}
fn times64(a: Array<Int64>, n: Int64, start: Int64): Void {
    mut s: Int64 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s * a[i];
            i++;
        }
    } catch ArithmeticOverflowError(e) {
        stdout.println("times64 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("times64 {s}");
}
fn inner64(a: Array<Int64>, b: Array<Int64>, n: Int64, start: Int64): Void {
    mut s: Int64 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s + a[i] * b[i];
            i++;
        }
    } catch ArithmeticOverflowError(e) {
        stdout.println("inner64 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("inner64 {s}");
}
fn total32(a: Array<Int32>, n: Int64, start: Int32): Void {
    mut s: Int32 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s + a[i];
            i++;
        }
    } catch ArithmeticOverflowError(e) {
        stdout.println("total32 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("total32 {s}");
}
fn times32(a: Array<Int32>, n: Int64, start: Int32): Void {
    mut s: Int32 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s * a[i];
            i++;
        }
    } catch ArithmeticOverflowError(e) {
        stdout.println("times32 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("times32 {s}");
}
fn inner32(a: Array<Int32>, b: Array<Int32>, n: Int64, start: Int32): Void {
    mut s: Int32 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            s = s + a[i] * b[i];
            i++;
        }
    } catch ArithmeticOverflowError(e) {
        stdout.println("inner32 {e.code()} at {i} {s}");
        return;
    }
    stdout.println("inner32 {s}");
}

fn rewound(a: Array<Float64>, b: Array<Float64>, n: Int64, start: Float64): Void {
    mut s: Float64 = start;
    mut i: Int64 = 0;
    try {
        while i < n {
            inmut old: Float64 = s;
            s = s + a[i] * b[i];
            s = old + 1.0f;
            i++;
        }
    } catch FloatNanError(e) {
        stdout.println("rewound {e.code()} at {i} {s}");
        return;
    }
    stdout.println("rewound {s}");
}

fn spread(a: Array<Float64>, first: Int64, last: Int64, step: Int64): Void {
    mut s: Float64 = 0.0f;
    mut at: Int64 = -1;
    try {
        for i in {first}..={last}:{step} {
            at = i;
            s = s + a[i];
        }
    } catch FloatNanError(e) {
        stdout.println("spread {e.code()} at {at} {s}");
        return;
    }
    stdout.println("spread {s} {at}");
}

fn stepped(a: Array<Int64>, i: Int64, touch: Boolean): Void {
    mut j: Int64 = i;
    try {
        if touch {
            a[j] = 1;
        }
        j = j + 1;
        stdout.println("stepped {j}");
    } catch ArithmeticOverflowError(e) {
        stdout.println("stepped {e.code()} {j}");
    }
}

fn main(): Void {
    for length in [0, 1, 11, 12, 13, 63, 64, 65, 128, 200] {
        report("whole", fresh(length), fresh(length), 0, length, 3);
        run_through(fresh(length), 0, length - 1);
        run_ranged(fresh(length), 5, length);
        inmut sums: Array<Int64> = fresh(length);
        carried(sums, length);
        stdout.println("carried {digest(sums)}");
        inmut flags: Array<Boolean> = Array(length);
        for mut i: Int64 = 0; i < length; i++ { flags[i] = i % 3 == 0; }
        negate(flags, flags, length);
        mut lit: Int64 = 0;
        for mut i: Int64 = 0; i < length; i++ { if flags[i] { lit++; } }
        stdout.println("flags {lit}");
    }
    inmut big: Int64 = 9223372036854775807;
    for at in [0, 31, 63, 64, 96, 127, 128, 130, 135] {
        inmut bad: Array<Int64> = fresh(136);
        bad[at] = big;
        report("overflow", fresh(136), bad, 0, 136, 2);
    }
    // Overflows at turns 2, 8, 64 and 128.
    inmut scales: Array<Int64> = [big, 1152921504606846976, 144115188075855872, 72057594037927936];
    for scale in scales {
        run_ranged(fresh(136), scale, 136);
    }
    run_at_the_edge(big - 40, big, big - 40);
    run_at_the_edge(big - 40, big - 1, big - 40);
    report("negative start", fresh(100), fresh(100), -3, 50, 3);
    run_through(fresh(100), -2, 40);
    inmut ahead: Array<Int64> = fresh(200);
    report("reads ahead", ahead, ahead, 1, 199, 2);
    inmut behind: Array<Int64> = fresh(200);
    report("reads behind", behind, behind, -1, 150, 1);
    inmut inf: Float64 = Float64.POSITIVE_INFINITY;
    inmut minus: Float64 = Float64.NEGATIVE_INFINITY;
    for at in [0, 1, 63, 64, 65, 135] {
        inmut a: Array<Float64> = Array(136);
        inmut b: Array<Float64> = Array(136);
        inmut c: Array<Float64> = Array(136);
        for mut i: Int64 = 0; i < 136; i++ {
            a[i] = 0.5f;
            b[i] = 1.0f;
            c[i] = 1.0f;
        }
        sum64(a, 136, 0.0f);
        less64(a, 136, 0.0f);
        dot64(a, b, 136, 0.0f);
        product64(b, 136, 1.0f);
        // Zero times infinity, in the turn `at`.
        c[at] = 0.0f;
        b[at] = inf;
        dot64(c, b, 136, 0.0f);
        b[at] = 1.0f;
        // Infinity less infinity.
        a[0] = inf;
        a[at] = minus;
        if at == 0 {
            sum64(a, 136, inf);
            less64(a, 136, minus);
        } else {
            sum64(a, 136, 0.0f);
            a[at] = inf;
            less64(a, 136, 0.0f);
        }
        // Zero times infinity, against the product so far.
        c[0] = 0.0f;
        c[at] = inf;
        if at == 0 {
            product64(c, 136, 0.0f);
        } else {
            product64(c, 136, 1.0f);
        }
    }
    for at in [0, 1, 63, 64, 65, 135] {
        inmut a: Array<Float32> = Array(136);
        inmut b: Array<Float32> = Array(136);
        inmut c: Array<Float32> = Array(136);
        for mut i: Int64 = 0; i < 136; i++ {
            a[i] = 0.5f as Float32;
            b[i] = 1.0f as Float32;
            c[i] = 1.0f as Float32;
        }
        sum32(a, 136, 0.0f as Float32);
        less32(a, 136, 0.0f as Float32);
        dot32(a, b, 136, 0.0f as Float32);
        product32(b, 136, 1.0f as Float32);
        // Zero times infinity, in the turn `at`.
        c[at] = 0.0f as Float32;
        b[at] = inf as Float32;
        dot32(c, b, 136, 0.0f as Float32);
        b[at] = 1.0f as Float32;
        // Infinity less infinity.
        a[0] = inf as Float32;
        a[at] = minus as Float32;
        if at == 0 {
            sum32(a, 136, inf as Float32);
            less32(a, 136, minus as Float32);
        } else {
            sum32(a, 136, 0.0f as Float32);
            a[at] = inf as Float32;
            less32(a, 136, 0.0f as Float32);
        }
        // Zero times infinity, against the product so far.
        c[0] = 0.0f as Float32;
        c[at] = inf as Float32;
        if at == 0 {
            product32(c, 136, 0.0f as Float32);
        } else {
            product32(c, 136, 1.0f as Float32);
        }
    }
    for at in [0, 1, 63, 64, 65, 135] {
        inmut a: Array<Int64> = Array(136);
        inmut ones: Array<Int64> = Array(136);
        for mut i: Int64 = 0; i < 136; i++ {
            a[i] = 1;
            ones[i] = 1;
        }
        total64(a, 136, 1);
        times64(a, 136, 2);
        inner64(a, ones, 136, 1);
        inmut top: Int64 = 9223372036854775807;
        a[at] = top;
        total64(a, 136, 1);
        times64(a, 136, 2);
        inner64(a, ones, 136, 1);
    }
    for at in [0, 1, 63, 64, 65, 135] {
        inmut a: Array<Int32> = Array(136);
        inmut ones: Array<Int32> = Array(136);
        for mut i: Int64 = 0; i < 136; i++ {
            a[i] = 1;
            ones[i] = 1;
        }
        total32(a, 136, 1);
        times32(a, 136, 2);
        inner32(a, ones, 136, 1);
        inmut top: Int32 = 2147483647;
        a[at] = top;
        total32(a, 136, 1);
        times32(a, 136, 2);
        inner32(a, ones, 136, 1);
    }
    for at in [0, 1, 63, 64, 65, 135] {
        inmut a: Array<Float64> = Array(136);
        inmut b: Array<Float64> = Array(136);
        for mut i: Int64 = 0; i < 136; i++ {
            b[i] = 1.0f;
        }
        // Infinity less infinity, in a value the turn then writes over.
        a[at] = Float64.NEGATIVE_INFINITY;
        rewound(a, b, 136, Float64.POSITIVE_INFINITY);
    }
    for at in [0, 1, 63, 64, 65, 135] {
        inmut a: Array<Float64> = Array(136);
        for mut i: Int64 = 0; i < 136; i++ {
            a[i] = 0.5f;
        }
        a[0] = Float64.POSITIVE_INFINITY;
        a[at] = Float64.NEGATIVE_INFINITY;
        spread(a, 0, 135, 1);
        spread(a, 135, 0, -1);
        spread(a, 0, 135, 3);
        spread(a, 1, 135, 1);
        spread(a, 5, 5, 1);
    }
    stepped(fresh(4), 3, true);
    stepped(fresh(4), -4, true);
    stepped(fresh(4), 9223372036854775807, false);
    // Within bounds, past them at each place around a block of turns, at the
    // end of `Int64`, and with steps that do not go up.
    stride(1, 0, 1000, 0, 3);
    stride(2, 0, 999, 0, 1);
    stride(3, 0, 999, 0, 37);
    stride(5, 0, 1000, 0, 5000);
    stride(6, 0, 192, 0, 3);
    stride(7, 0, 193, 0, 3);
    stride(8, 9223372036854775000, 9223372036854775807, 9223372036854775000, 13);
    stride(9, 9223372036854775000, 9223372036854775800, 9223372036854775000, 8);
    stride(10, 9223372036854775000, 9223372036854775800, 9223372036854775000, 30);
    stride(13, -5, 40, -5, 9223372036854775807);
    stdout.println("failing");
    // An index outside its array ends the program: one per run.
    FAILING
}
main();
"#;
    let failing = [
        "",
        "report(\"a\", fresh(200), fresh(0), 0, 136, 3);",
        "report(\"b\", fresh(200), fresh(64), 0, 136, 3);",
        "report(\"c\", fresh(200), fresh(135), 0, 136, 3);",
        "report(\"d\", fresh(0), fresh(200), 0, 136, 3);",
        "report(\"e\", fresh(64), fresh(200), 0, 136, 3);",
        "report(\"f\", fresh(135), fresh(200), 0, 136, 3);",
        "report(\"g\", fresh(100), fresh(100), -101, 50, 3);",
        "report(\"h\", fresh(100), fresh(100), big - 20, 50, 3);",
        "run_through(fresh(64), 0, 135);",
        "run_through(fresh(100), big - 2, big);",
        "run_at_the_edge(-5, big, -5);",
        "wrapped(fresh(100), fresh(200), 50);",
        "stride(4, 0, 3000, 0, 3);",
        "stride(11, 500, 1000, 0, -7);",
        "stride(12, 0, 9223372036854775807, 0, 9223372036854775807);",
    ];
    let dir = workspace("versioned_loops");
    for (number, call) in failing.iter().enumerate() {
        write_entry(dir.join("loops.zrk"), source.replace("FAILING", call))
            .expect("write the program");
        let run = |extra: &[&str]| {
            let output = TestCommand::new(compiler())
                .args(["run", "loops.zrk"])
                .args(extra)
                .current_dir(&dir)
                .output()
                .expect("run the compiler");
            (
                output.status.code(),
                String::from_utf8_lossy(&output.stdout).into_owned(),
                String::from_utf8_lossy(&output.stderr).into_owned(),
            )
        };
        let checked = run(&[]);
        assert!(checked.1.contains("failing"), "{checked:?}");
        assert_eq!(checked.0 == Some(0), number == 0, "{call}: {checked:?}");
        assert_eq!(run(&["--release"]), checked, "{call}");
    }
}

#[test]
fn versioned_nests_fail_where_checked_nests_fail() {
    let source = r#"
import { stdout } from std.io;

fn fresh(length: Int64): Array<Int64> {
    inmut a: Array<Int64> = Array(length);
    for mut i: Int64 = 0; i < length; i++ { a[i] = i % 7 + 1; }
    return a;
}

fn digest(a: Array<Int64>): Int64 {
    mut d: Int64 = 0;
    for mut i: Int64 = 0; i < a.length; i++ { d = (d % 1000003) * 31 + a[i]; }
    return d;
}

fn grid(a: Array<Int64>, rows: Int64, cols: Int64): Void {
    for mut i: Int64 = 0; i < rows; i++ {
        for mut j: Int64 = 0; j < cols; j++ {
            a[i * cols + j] = a[i * cols + j] + i * 10 + j;
        }
    }
}

fn pairs(a: Array<Int64>, n: Int32): Void {
    for mut i = 0; i < n; i++ {
        for mut j = i + 1; j < n; j++ {
            a[i] = a[i] + a[j];
            a[j] = a[j] - 1;
        }
    }
}

fn five(a: Array<Int64>, b: Array<Int64>): Void {
    for mut i = 0; i < 5; i++ {
        b[i] = b[i] + 1;
        for mut j = i + 1; j < 5; j++ {
            inmut d = a[i] - a[j];
            b[i] = b[i] - d;
            b[j] = b[j] + d;
        }
    }
}

fn cube(a: Array<Int64>, n: Int64): Void {
    for mut i: Int64 = 0; i < n; i++ {
        for mut j: Int64 = i; j < n; j++ {
            for mut k: Int64 = 0; k <= j; k++ {
                a[(i * n + j) * n + k] = a[(i * n + j) * n + k] + i + j + k;
            }
        }
    }
}

fn spans(a: Array<Int64>, n: Int64, low: Int64, high: Int64): Void {
    for mut i: Int64 = 0; i < n; i++ {
        for mut j: Int64 = low; j < high; j++ {
            a[j] = a[j] + i;
        }
    }
}

fn strides(a: Array<Int64>, rows: Int64, cols: Int64): Void {
    for mut i: Int64 = 1; i < rows; i += 3 {
        for mut j: Int64 = i; j < cols; j += 2 {
            a[i + j] = a[i + j] + 1;
        }
    }
}

fn weigh(a: Array<Int64>, t: Array<Int64>, c: Array<Int64>, n: Int64): Void {
    mut i: Int64 = 0;
    mut j: Int64 = 0;
    mut k: Int64 = 0;
    mut sum: Int64 = 0;
    mut total: Int64 = 0;
    try {
        while i < n {
            j = 0;
            while j < n {
                sum = 0;
                k = 0;
                while k < n {
                    sum = sum + a[i * n + k] * t[j * n + k];
                    k++;
                }
                c[i * n + j] = sum;
                total = total + sum;
                j++;
            }
            total = total + i;
            i++;
        }
    } catch ArithmeticOverflowError(e) {
        stdout.println("weigh {e.code()} at {i} {j} {k} {sum} {total} {digest(c)}");
        return;
    }
    stdout.println("weigh {total} {digest(c)}");
}

fn short_weigh(a: Array<Int64>, c: Array<Int64>): Void {
    mut i: Int64 = 0;
    mut j: Int64 = 0;
    mut sum: Int64 = 0;
    try {
        while i < 6 {
            j = 0;
            while j < 6 {
                sum = sum + a[i * 6 + j];
                c[i * 6 + j] = sum;
                j++;
            }
            i++;
        }
    } catch ArithmeticOverflowError(e) {
        stdout.println("short {e.code()} at {i} {j} {sum} {digest(c)}");
        return;
    }
    stdout.println("short {sum} {digest(c)}");
}

fn floats(a: Array<Float64>, c: Array<Float64>, n: Int64, m: Int64): Void {
    mut i: Int64 = 0;
    mut j: Int64 = 0;
    mut sum: Float64 = 0.0f;
    mut total: Float64 = 0.0f;
    try {
        while i < n {
            j = 0;
            while j < m {
                sum = sum + a[i * m + j];
                j++;
            }
            c[i] = sum;
            total = total + sum;
            i++;
        }
    } catch FloatNanError(e) {
        stdout.println("floats {e.code()} at {i} {j} {sum} {total} {c[0]}");
        return;
    }
    stdout.println("floats {sum} {total}");
}

fn dots(a: Array<Float64>, c: Array<Float64>, n: Int64, m: Int64): Void {
    mut i: Int64 = 0;
    mut j: Int64 = 0;
    mut k: Int64 = 0;
    mut sum: Float64 = 0.0f;
    try {
        while i < n {
            j = 0;
            while j < n {
                sum = 0.0f;
                k = 0;
                while k < m {
                    sum = sum + a[i * m + k] * a[j * m + k];
                    k++;
                }
                c[i * n + j] = sum;
                j++;
            }
            i++;
        }
    } catch FloatNanError(e) {
        stdout.println("dots {e.code()} at {i} {j} {k} {sum}");
        return;
    }
    stdout.println("dots {sum} {c[0]} {c[c.length as Int64 - 1]}");
}

fn near64(a: Array<Int64>, start: Int64, limit: Int64, width: Int64): Void {
    mut i: Int64 = start;
    mut j: Int64 = 0;
    try {
        while i < limit {
            j = i;
            while j <= limit {
                a[j - start] = a[j - start] + 1;
                j++;
            }
            i++;
        }
        stdout.println("near64 {digest(a)}");
    } catch ArithmeticOverflowError(e) {
        stdout.println("near64 {e.code()} at {i} {j} {digest(a)}");
    }
}

fn near32(a: Array<Int64>, start: Int32, limit: Int32, width: Int32): Void {
    mut i: Int32 = start;
    mut j: Int32 = 0;
    try {
        while i < limit {
            j = i + width;
            while j < limit {
                a[j - start] = a[j - start] + 1;
                j++;
            }
            i++;
        }
        stdout.println("near32 {digest(a)}");
    } catch ArithmeticOverflowError(e) {
        stdout.println("near32 {e.code()} at {i} {j} {digest(a)}");
    }
}

fn unsigned(a: Array<Int64>, first: UInt32, count: UInt32): Void {
    mut i: UInt32 = first;
    mut j: UInt32 = 0;
    inmut one: UInt32 = 1;
    try {
        while i < count {
            j = 0;
            while j < count {
                inmut at: UInt32 = i + j - one;
                a[Int64(at)] = a[Int64(at)] + 1;
                j++;
            }
            i++;
        }
        stdout.println("unsigned {digest(a)}");
    } catch ArithmeticOverflowError(e) {
        stdout.println("unsigned {e.code()} at {i} {j} {digest(a)}");
    }
}

// At the first turn the inner loop is empty, but the proof of the nest cannot
// tell, so the original runs with the version of the inner loop.
fn lagged(a: Array<Float64>, rows: Int64): Void {
    mut i: Int64 = 0;
    mut j: Int64 = 0;
    mut sum: Float64 = 0.0f;
    try {
        while i < rows {
            j = 0;
            while j < i {
                sum = sum + a[i - 1] + a[j];
                j++;
            }
            i++;
        }
    } catch FloatNanError(e) {
        stdout.println("lagged {e.code()} at {i} {j} {sum}");
        return;
    }
    stdout.println("lagged {sum}");
}

// A digest of values up to the largest one of their type.
fn folded(a: Array<Int64>): Int64 {
    mut d: Int64 = 0;
    for mut i: Int64 = 0; i < a.length; i++ { d = (d % 1000003) * 31 + a[i] % 1000003; }
    return d;
}

// The inner loop runs only in some turns, so the outer one is proved alone.
fn marks(a: Array<Int64>, n: Int64, step: Int64): Void {
    mut i: Int64 = 0;
    mut j: Int64 = 0;
    mut count: Int64 = 0;
    try {
        while i < n {
            if a[i] == 0 {
                count = count + 1;
                j = i + step;
                while j < n {
                    a[j] = a[j] + i;
                    j += step;
                }
            }
            i++;
        }
    } catch ArithmeticOverflowError(e) {
        stdout.println("marks {e.code()} at {i} {j} {count} {folded(a)}");
        return;
    }
    stdout.println("marks {count} {folded(a)}");
}

fn gaps(length: Int64): Array<Int64> {
    inmut a: Array<Int64> = Array(length);
    for mut i: Int64 = 0; i < length; i++ { a[i] = i % 3; }
    return a;
}

fn zeros(length: Int64): Array<Float64> {
    inmut a: Array<Float64> = Array(length);
    return a;
}

fn run_spans(low: Int64, high: Int64): Void {
    inmut a: Array<Int64> = fresh(40);
    spans(a, 4, low, high);
    stdout.println("spans {digest(a)}");
}

fn run_grid(length: Int64, rows: Int64, cols: Int64): Void {
    inmut a: Array<Int64> = fresh(length);
    grid(a, rows, cols);
    stdout.println("grid {rows} {cols} {digest(a)}");
}

fn main(): Void {
    run_grid(35, 5, 7);
    run_grid(6000, 30, 200);
    run_grid(0, 0, 5);
    run_grid(0, 5, 0);
    run_grid(10, 3, -5);
    run_grid(10, -3, 5);
    run_grid(10, 0, 9223372036854775807);
    for n in [0, 1, 2, 5, 70] {
        inmut a: Array<Int64> = fresh(70);
        pairs(a, n as Int32);
        stdout.println("pairs {n} {digest(a)}");
        inmut c: Array<Int64> = fresh(1000);
        cube(c, (n % 10) as Int64);
        stdout.println("cube {n} {digest(c)}");
    }
    inmut same: Array<Int64> = fresh(5);
    five(same, same);
    inmut into: Array<Int64> = fresh(5);
    five(fresh(5), into);
    stdout.println("five {digest(same)} {digest(into)}");
    run_spans(3, 3);
    run_spans(5, 2);
    run_spans(0, 40);
    run_spans(39, 40);
    inmut least: Int64 = -9223372036854775807;
    inmut none: Array<Int64> = fresh(1);
    spans(none, 3, 9223372036854775807, least);
    spans(none, 3, least, least);
    stdout.println("spans {digest(none)}");
    inmut stepped: Array<Int64> = fresh(200);
    strides(stepped, 50, 100);
    stdout.println("strides {digest(stepped)}");
    for n in [3, 70] {
        for at in [0, 1, 64, 65, 69] {
            inmut a: Array<Int64> = fresh((n * n) as Int64);
            inmut t: Array<Int64> = Array((n * n) as Int64);
            for mut i: Int64 = 0; i < t.length; i++ { t[i] = 2; }
            weigh(a, t, fresh((n * n) as Int64), n as Int64);
            // Row `at`, column 2, or the last there is.
            inmut row: Int64 = if at < n { at as Int64 } else { (n - 1) as Int64 };
            inmut top: Int64 = 9223372036854775807;
            a[row * (n as Int64) + 2] = top;
            weigh(a, t, fresh((n * n) as Int64), n as Int64);
        }
    }
    for at in [0, 7, 17, 35] {
        inmut a: Array<Int64> = fresh(36);
        inmut top: Int64 = 9223372036854775807;
        a[at] = top;
        short_weigh(a, fresh(36));
    }
    for at in [0, 1, 99, 255, 256, 257, 500, 998, 999] {
        inmut a: Array<Float64> = Array(1000);
        for mut i: Int64 = 0; i < 1000; i++ { a[i] = 1.0f; }
        floats(a, zeros(10), 10, 100);
        dots(a, zeros(100), 10, 100);
        // Infinity less infinity, in the turn that reads `at`.
        a[0] = Float64.POSITIVE_INFINITY;
        a[at] = Float64.NEGATIVE_INFINITY;
        floats(a, zeros(10), 10, 100);
        floats(a, zeros(100), 100, 10);
        dots(a, zeros(100), 10, 100);
        a[0] = 0.0f;
        a[at] = Float64.POSITIVE_INFINITY;
        dots(a, zeros(100), 10, 100);
    }
    for at in [0, 1, 63, 64, 65, 135] {
        inmut a: Array<Float64> = zeros(200);
        for mut i: Int64 = 0; i < 200; i++ { a[i] = 1.0f; }
        lagged(a, 200);
        a[0] = Float64.POSITIVE_INFINITY;
        a[at] = Float64.NEGATIVE_INFINITY;
        lagged(a, 200);
    }
    for at in [0, 1, 63, 64, 65, 135] {
        inmut a: Array<Int64> = gaps(200);
        marks(a, 200, 1);
        marks(gaps(200), 200, 7);
        inmut top: Int64 = 9223372036854775807;
        inmut b: Array<Int64> = gaps(200);
        b[at] = top;
        marks(b, 200, 1);
    }
    marks(gaps(0), 0, 1);
    near64(fresh(40), 9223372036854775780, 9223372036854775806, 0);
    near64(fresh(40), 9223372036854775780, 9223372036854775807, 0);
    near32(fresh(60), 2147483600, 2147483647, 0);
    near32(fresh(60), 2147483600, 2147483646, 1);
    near32(fresh(60), 2147483600, 2147483646, 40);
    near32(fresh(60), 2147483600, 2147483647, 2);
    unsigned(fresh(100), 1, 30);
    unsigned(fresh(100), 0, 30);
    stdout.println("failing");
    // An index outside its array ends the program: one per run.
    FAILING
}
main();
"#;
    let failing = [
        "",
        // One short of the last element, of the first row and of half.
        "run_grid(34, 5, 7);",
        "run_grid(6, 5, 7);",
        "run_grid(17, 5, 7);",
        // A limit one too large, or an array too short for an inner loop.
        "run_grid(35, 6, 7);",
        "run_grid(35, 5, 8);",
        "run_grid(35, 9223372036854775807, 7);",
        "pairs(fresh(69), 70);",
        "pairs(fresh(1), 70);",
        "cube(fresh(124), 5);",
        "spans(fresh(40), 4, 0, 41);",
        "spans(fresh(40), 4, -41, 40);",
        "strides(fresh(100), 50, 100);",
        "five(fresh(4), fresh(5));",
        "five(fresh(5), fresh(0));",
        "lagged(zeros(198), 200);",
        "marks(gaps(199), 200, 7);",
        "marks(gaps(50), 200, 60);",
    ];
    let dir = workspace("versioned_nests");
    for (number, call) in failing.iter().enumerate() {
        write_entry(dir.join("nests.zrk"), source.replace("FAILING", call))
            .expect("write the program");
        let run = |extra: &[&str]| {
            let output = TestCommand::new(compiler())
                .args(["run", "nests.zrk"])
                .args(extra)
                .current_dir(&dir)
                .output()
                .expect("run the compiler");
            (
                output.status.code(),
                String::from_utf8_lossy(&output.stdout).into_owned(),
                String::from_utf8_lossy(&output.stderr).into_owned(),
            )
        };
        let checked = run(&[]);
        assert!(checked.1.contains("failing"), "{checked:?}");
        assert_eq!(checked.0 == Some(0), number == 0, "{call}: {checked:?}");
        assert_eq!(run(&["--release"]), checked, "{call}");
    }
}

#[test]
fn a_task_cancelled_during_a_long_versioned_loop_ends_as_a_checked_one() {
    let source = r#"import { stdout } from std.io;

fn fill(a: Array<Int64>, rounds: Int64): Int64 {
    mut sum: Int64 = 0;
    for mut r: Int64 = 0; r < rounds; r++ {
        for mut i: Int64 = 0; i < a.length; i++ {
            a[i] = a[i] + 1;
            sum = sum + a[i];
        }
    }
    return sum;
}

fn cancel_later(job: Job<Void>): Boolean {
    Timer.sleep(1ms);
    job.cancel();
    return true;
}

fn work(): Void {
    inmut a: Array<Int64> = Array(1000);
    try {
        stdout.println("sum {fill(a, 20000)}");
        Timer.sleep(1s);
        stdout.println("not cancelled");
    } finally {
        stdout.println("finally {a[999]}");
    }
}

fn main(): Void {
    concurrent {
        inmut job = spawn {
            work();
        };
        inmut cancelled: Boolean = cancel_later(job);
        _ = job;
    }
    stdout.println("done");
}
main();
"#;
    let printed = debug_and_release("versioned_cancel", source);
    assert_eq!(printed, "sum 200010000000\nfinally 20000\ndone\n");
}

#[test]
fn a_collection_waits_for_a_thread_in_a_long_versioned_loop() {
    let source = r#"import { stdout } from std.io;

class Node {
    mut next: Node?;
    construct() { }
}

fn fill(a: Array<Int64>, rounds: Int64): Int64 {
    mut sum: Int64 = 0;
    for mut r: Int64 = 0; r < rounds; r++ {
        for mut i: Int64 = 0; i < a.length; i++ {
            a[i] = a[i] + 1;
            sum = sum + a[i];
        }
    }
    return sum;
}

fn churn(n: Int64): Int64 {
    mut made: Int64 = 0;
    for mut i: Int64 = 0; i < n; i++ {
        mut a = Node();
        mut b = Node();
        a.next = b;
        b.next = a;
        made = made + 1;
    }
    return made;
}

fn part(which: Int64): Int64 {
    if which == 0 {
        inmut a: Array<Int64> = Array(1000);
        return fill(a, 20000);
    }
    return churn(400000);
}

fn main(): Void {
    inmut::strict values: List<Int64> = [0, 1];
    mut parts: List<Int64> = values.parallel.map((which: Int64): Int64 => part(which));
    stdout.println("{parts[0]} {parts[1]}");
}
main();
"#;
    let printed = debug_and_release("versioned_collection", source);
    assert_eq!(printed, "200010000000 400000\n");
}

/// What a program prints, the same when checked and when versioned.
fn debug_and_release(name: &str, source: &str) -> String {
    let dir = workspace(name);
    write_entry(dir.join("main.zrk"), source).expect("write the program");
    let run = |extra: &[&str]| {
        let output = TestCommand::new(compiler())
            .args(["run", "main.zrk"])
            .args(extra)
            .current_dir(&dir)
            .output()
            .expect("run the compiler");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let checked = run(&[]);
    assert_eq!(run(&["--release"]), checked);
    checked
}

#[test]
fn range_loops_at_the_edges_of_their_type_walk_the_same_in_release() {
    let types: [(&str, i128, i128); 6] = [
        ("Int8", i8::MIN.into(), i8::MAX.into()),
        ("UInt8", 0, u8::MAX.into()),
        ("Int16", i16::MIN.into(), i16::MAX.into()),
        ("Int32", i32::MIN.into(), i32::MAX.into()),
        ("Int64", i64::MIN.into(), i64::MAX.into()),
        ("UInt64", 0, u64::MAX.into()),
    ];
    let mut functions = String::new();
    let mut calls = String::new();
    for (ty, _, _) in types {
        // The place of this turn above `base`, read in an array.
        let at = if ty == "UInt64" {
            "Int64(i - base)"
        } else {
            "Int64(i) - Int64(base)"
        };
        for (name, range) in [
            ("closed", "{lo}..={hi}"),
            ("open", "{lo}..{hi}"),
            ("strided", "{lo}..={hi}:{stride}"),
        ] {
            functions.push_str(&format!(
                "fn {name}_{ty}(a: Array<Int64>, lo: {ty}, hi: {ty}, base: {ty}, stride: {ty}): Void {{\n    \
                     mut s: Int64 = 0;\n    \
                     mut turns: Int64 = 0;\n    \
                     for i in {range} {{\n        \
                         s = s + a[3] + a[{at}];\n        \
                         turns = turns + 1;\n    \
                     }}\n    \
                     stdout.println(\"{name} {ty} {{lo}} {{hi}} {{turns}} {{s}}\");\n\
                 }}\n"
            ));
        }
    }
    for (ty, lowest, highest) in types {
        let signed = lowest < 0;
        // `MIN` has no literal of its own in every type.
        let value = |v: i128| {
            if v == lowest && signed {
                format!("{ty}.MIN")
            } else if v == highest {
                format!("{ty}.MAX")
            } else {
                v.to_string()
            }
        };
        let mut case = 0;
        let mut call = |name: &str, lo: i128, hi: i128, stride: i128| {
            // The longest walks do not fit in the narrowest types.
            if lo.min(hi) < lowest || lo.max(hi) > highest {
                return;
            }
            case += 1;
            let base = lo.min(hi);
            calls.push_str(&format!(
                "if true {{\n    \
                     inmut lo{case}: {ty} = {};\n    \
                     inmut hi{case}: {ty} = {};\n    \
                     inmut base{case}: {ty} = {};\n    \
                     inmut stride{case}: {ty} = {stride};\n    \
                     {name}_{ty}(a, lo{case}, hi{case}, base{case}, stride{case});\n\
                 }}\n",
                value(lo),
                value(hi),
                value(base),
            ));
        };
        let two = if signed { -2 } else { 2 };
        for turns in [1, 5, 11, 12, 13, 30, 64, 65, 200] {
            for end in [highest, highest - 1] {
                call("closed", end - (turns - 1), end, 1);
                call("open", end - turns, end, 1);
            }
        }
        for turns in [1, 13, 65, 200] {
            // Downwards from the top and to the bottom, and upwards from it.
            call(
                "closed",
                highest,
                highest - (turns - 1),
                if signed { -1 } else { 1 },
            );
            call(
                "closed",
                lowest + (turns - 1),
                lowest,
                if signed { -1 } else { 1 },
            );
            call("closed", lowest, lowest + (turns - 1), 1);
            call("strided", highest - 2 * turns, highest, 2);
            call("strided", highest - (2 * turns - 1), highest, 2);
            // An unsigned stride cannot say "two, downwards".
            if signed {
                call("strided", highest, highest - 2 * turns, two);
                call("strided", lowest + 2 * turns, lowest, two);
                call("strided", lowest + (2 * turns - 1), lowest, two);
            }
            call("strided", lowest, lowest + 2 * turns, 2);
        }
        call("open", highest, highest, 1);
        call("closed", highest, highest, 1);
        call("open", lowest, lowest, 1);
        call("closed", lowest, lowest, 1);
    }
    let source = format!(
        "import {{ stdout }} from std.io;\n{functions}fn main(): Void {{\n    \
             inmut a: Array<Int64> = Array(512);\n    \
             for mut i: Int64 = 0; i < 512; i++ {{\n        a[i] = i;\n    }}\n\
             {calls}}}\nmain();\n"
    );

    let dir = workspace("range_edges");
    write_entry(dir.join("edges.zrk"), source).expect("write the program");
    let run = |extra: &[&str]| {
        let output = TestCommand::new(compiler())
            .args(["run", "edges.zrk"])
            .args(extra)
            .current_dir(&dir)
            .output()
            .expect("run the compiler");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let checked = run(&[]);
    assert_eq!(checked.0, Some(0), "{checked:?}");
    assert_eq!(run(&["--release"]), checked);
}
