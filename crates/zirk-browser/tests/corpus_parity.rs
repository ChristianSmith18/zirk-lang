//! Differential evidence for the browser interpreter: every valid program in
//! the native end-to-end corpus either reproduces its recorded native output
//! through the browser `run` operation, or appears in `EXCLUDED` with the
//! browser capability that explains why it cannot run there.
//!
//! The exclusion list is exhaustive in both directions. A program that starts
//! passing must leave the list, and a program that fails without being listed
//! fails this test, so the browser claim cannot drift from the evidence.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use zirk_browser::contract::{Completion, FailureKind, Request, Response};

/// Programs that fill the heap to make the native collector run, past what the
/// browser allows.
const OVER_THE_HEAP_LIMIT: &[&str] = &[
    "collections_large_text_keys",
    "json_decode_list",
    "json_many_values",
    "native_results_survive_collection",
];

/// Programs the browser deliberately cannot run, with the feature label the
/// capability diagnostic must name.
const EXCLUDED: &[(&str, &str)] = &[
    ("app_shutdown_grace_configured", "managed background work"),
    (
        "background_error_handler_failure_contained",
        "managed background work",
    ),
    (
        "background_error_handler_receives_throwable",
        "managed background work",
    ),
    ("capturing_closures_once", "type Mutex"),
    ("evaluated_once_channels", "type Channel"),
    ("sequence_sum_overflow_parallel", "`parallel` regions"),
    ("std_data_rules", "extern `zirk_rt_date_today`"),
    ("std_system", "instruction FilesystemCall"),
    ("lambda_with_code_after_its_return", "type Mutex"),
    ("sync_barrier", "type Job"),
    ("sync_once", "type Mutex"),
    ("sync_rwlock", "type Mutex"),
    ("sync_semaphore", "timers"),
    ("atomic_annotation_on_a_local", "type Atomic"),
    ("atomic_managed_operations", "type Atomic"),
    ("atomic_supported_type", "type Atomic"),
    ("channel_status_properties", "type Channel"),
    ("collections_map_channel_values", "type Channel"),
    ("concurrent_clone_and_drain", "type Channel"),
    ("concurrent_bindings_used_anywhere", "job handles"),
    ("concurrent_dataflow", "job handles"),
    (
        "concurrent_detach_capacity_and_reuse",
        "managed background work",
    ),
    (
        "concurrent_detach_runs_and_drains",
        "managed background work",
    ),
    ("concurrent_dropped_handles", "type Atomic"),
    ("concurrent_fanout", "job handles"),
    ("concurrent_variable_without_initializer", "job handles"),
    ("generics_lifted_bodies", "job handles"),
    ("concurrent_each_caller_cancel_joins", "type Job"),
    (
        "concurrent_each_fail_fast_cancels_and_joins",
        "managed completion outcomes",
    ),
    (
        "concurrent_each_invalid_before_admission",
        "managed completion outcomes",
    ),
    ("concurrent_each_ordered", "managed completion outcomes"),
    ("concurrent_each_settled_caller_cancel_joins", "type Job"),
    (
        "concurrent_each_settled_ordered",
        "managed completion outcomes",
    ),
    ("concurrent_first_all_fail_suppressed", "timers"),
    ("concurrent_first_cleanup_failure", "job handles"),
    ("concurrent_first_completion_order", "job handles"),
    ("concurrent_first_failure_then_success", "timers"),
    ("concurrent_first_tie_input_order", "job handles"),
    ("concurrent_within_first_caller_cancellation", "timers"),
    (
        "concurrent_within_first_roots_managed_winner",
        "job handles",
    ),
    ("concurrent_within_first_timeout", "job handles"),
    ("concurrent_within_first_timeout_joins_cleanup", "timers"),
    ("concurrent_within_first_winner", "job handles"),
    ("concurrent_within_negative_duration", "job handles"),
    ("concurrent_within_settled_success", "job handles"),
    ("concurrent_within_settled_timeout", "job handles"),
    ("concurrent_within_settled_timeout_joins_cleanup", "timers"),
    (
        "concurrent_settled_failure_channels",
        "managed completion outcomes",
    ),
    (
        "concurrent_settled_nested_payload",
        "managed completion outcomes",
    ),
    ("concurrent_settled_success", "managed completion outcomes"),
    ("concurrent_binding_failure", "timers"),
    ("concurrent_body_leaves", "timers"),
    ("concurrent_jump_failure_reaches_the_outer_try", "timers"),
    ("concurrent_sibling_failure", "timers"),
    ("concurrent_top_level_leaves", "structured concurrency"),
    ("concurrent_spawn_loop", "structured concurrency"),
    ("concurrent_task_capacity_ceiling", "structured concurrency"),
    ("dependent_local_only", "type Dependent"),
    ("extern_call", "`unsafe` journal blocks"),
    ("http_cookie_jar", "native HTTP transport"),
    ("http_response_add_header", "native HTTP transport"),
    ("http_response_set_cookie", "native HTTP transport"),
    ("http_router_many_routes", "native HTTP transport"),
    ("instant_now", "extern `zirk_rt_instant_now`"),
    ("native_slice_basic", "`unsafe` journal blocks"),
    (
        "native_slice_bounds_error_caught",
        "`unsafe` journal blocks",
    ),
    ("mutex_with_exception_unlock", "type Mutex"),
    ("mutex_with_mutates_payload", "type Mutex"),
    ("parallel_adapter", "`parallel` regions"),
    ("parallel_cores_option", "`parallel` regions"),
    ("parallel_errors", "`parallel` regions"),
    ("parallel_for", "`parallel` regions"),
    ("parallel_plain_captures", "`parallel` regions"),
    ("collections_callback_throws_parallel", "`parallel` regions"),
    ("application_spawn_service_capacity_catch", "ServiceReady"),
    ("application_spawn_service_lambda", "ServiceStart"),
    ("application_spawn_service_named", "ServiceReady"),
    (
        "application_spawn_service_ready_lifecycle_error",
        "ServiceStart",
    ),
    ("service_failure_default_report", "ServiceReady"),
    ("service_failure_handler_throws", "ServiceReady"),
    ("service_failure_reaches_handler", "ServiceReady"),
    (
        "background_failure_default_report",
        "managed background work",
    ),
    ("service_returns_after_ready", "ServiceReady"),
    ("service_returns_before_ready", "managed background work"),
    ("service_returns_default_report", "ServiceReady"),
    ("service_throws_before_ready", "managed background work"),
    ("phase_4e_surface", "type Dependent"),
    ("pin_automatic_unpin", "type Pin"),
    ("nullable_reference_fields", "`unsafe` journal blocks"),
    ("pointer_from_class_field", "`unsafe` journal blocks"),
    ("pointer_from_class_field_value", "`unsafe` journal blocks"),
    ("pointer_from_nested_class_field", "`unsafe` journal blocks"),
    ("pointer_offset_cast", "`unsafe` journal blocks"),
    ("pointer_read_write", "`unsafe` journal blocks"),
    ("slice_extent_ok", "`unsafe` journal blocks"),
    ("json_stream_source_sink", "timers"),
    (
        "temporal_monotonic_clock",
        "extern `zirk_rt_datetime_now_local`",
    ),
    (
        "classes_named_like_the_library",
        "extern `zirk_rt_monotonic_nanos`",
    ),
    (
        "local_time_keeps_the_fraction",
        "extern `zirk_rt_datetime_now_local`",
    ),
    ("timer_every_stops", "structured concurrency"),
    ("timer_sleep_yields", "timers"),
    ("top_level_branches", "structured concurrency"),
    ("thread_run_managed_result", "managed native threads"),
    ("thread_run_throwable", "managed native threads"),
    ("optional_call_consumes_once", "resource transfer"),
    ("transfer_resource", "resource transfer"),
    ("typed_channel_basic", "type Channel"),
    ("universal_to_string", "type Channel"),
    ("recursion_levels", "managed native threads"),
    ("recursion_levels_cancel", "timers"),
    ("typed_thread_run_result", "managed native threads"),
    (
        "unsafe_field_pointer_keeps_its_object",
        "`unsafe` journal blocks",
    ),
    (
        "unsafe_journal_commit_durable_before_commit_block",
        "`unsafe` journal blocks",
    ),
    (
        "unsafe_journal_commit_on_success",
        "`unsafe` journal blocks",
    ),
    (
        "unsafe_journal_local_declared_inside_not_journaled",
        "`unsafe` journal blocks",
    ),
    (
        "unsafe_journal_rollback_on_break",
        "`unsafe` journal blocks",
    ),
    (
        "unsafe_journal_rollback_on_continue",
        "`unsafe` journal blocks",
    ),
    (
        "unsafe_journal_rollback_on_error",
        "`unsafe` journal blocks",
    ),
    (
        "unsafe_journal_rollback_on_return",
        "`unsafe` journal blocks",
    ),
    (
        "unsafe_journal_rollback_two_writes_reverse_order",
        "`unsafe` journal blocks",
    ),
    (
        "unsafe_journal_commit_follows_the_path",
        "`unsafe` journal blocks",
    ),
    (
        "unsafe_journal_rollback_after_collection",
        "`unsafe` journal blocks",
    ),
    (
        "unsafe_rollback_after_calls_and_exits",
        "`unsafe` journal blocks",
    ),
    ("std_net_address_operations", "instruction NetworkOperation"),
    ("std_net_address_values", "instruction NetworkOperation"),
    ("library_value_text", "instruction NetworkOperation"),
    ("std_net_namespace", "IP address parsing"),
    ("mutex_map_values", "type Mutex"),
    ("temporal_timers", "timers"),
    ("values_survive_a_channel_send", "type Channel"),
    ("handbook_path", "native filesystem access"),
    ("handbook_time_duration", "timers"),
    ("handbook_time_zones", "zirk_rt_date_today"),
    ("task_stack_large_frames", "managed completion outcomes"),
    ("union_storage_under_collection", "type Channel"),
    ("builtin_callback_throws", "managed native threads"),
    ("concurrent_job_after_block", "structured concurrency"),
    ("concurrent_nested_start", "structured concurrency"),
    ("concurrent_top_level", "job handles"),
    ("written_type_arguments", "type Channel"),
];

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zirk-cli/tests/corpus/valid")
}

/// Runs the programs that have an expected output, several at a time, and
/// answers in the order they were given.
fn run_side_by_side(programs: &[PathBuf]) -> Vec<(String, String, Response)> {
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        while let Some((at, path)) = {
            let at = next.fetch_add(1, Ordering::Relaxed);
            programs.get(at).map(|path| (at, path))
        } {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let Ok(expected) = fs::read_to_string(path.with_extension("out")) else {
                continue; // Not a runnable end-to-end program.
            };
            let response = zirk_browser::run(Request {
                api_version: zirk_browser::API_VERSION,
                trace: None,
                package_graph: None,
                source: fs::read_to_string(path).expect("corpus source"),
                virtual_name: format!("corpus/{name}.zrk"),
                limits: None,
            });
            done.push((at, (name, expected, response)));
        }
        done
    };
    let workers = std::thread::available_parallelism().map_or(1, |cores| cores.get().min(6));
    let mut done: Vec<_> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..workers).map(|_| scope.spawn(work)).collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("a worker finishes"))
            .collect()
    });
    done.sort_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, answer)| answer).collect()
}

#[test]
fn native_corpus_runs_in_the_browser_or_is_explicitly_excluded() {
    let mut programs: Vec<PathBuf> = fs::read_dir(corpus_dir())
        .expect("corpus directory")
        .map(|entry| entry.expect("corpus entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "zrk"))
        .collect();
    programs.sort();

    let mut problems = Vec::new();
    let mut passed = 0usize;
    let mut excluded_seen = 0usize;
    for (name, expected, response) in run_side_by_side(&programs) {
        let output: String = response
            .output
            .iter()
            .map(|event| event.text.as_str())
            .collect();
        let excluded = EXCLUDED.iter().find(|(excluded, _)| *excluded == name);
        match (excluded, &response.failure) {
            (None, None) => {
                if response.completion != Some(Completion::Completed) || output != expected {
                    problems.push(format!(
                        "{name}: browser output differs from native\nexpected: {expected:?}\nactual:   {output:?}\ncompletion: {:?}\ndiagnostics: {:?}",
                        response.completion,
                        response.diagnostics.iter().map(|diagnostic| (&diagnostic.code, &diagnostic.message)).collect::<Vec<_>>()
                    ));
                } else {
                    passed += 1;
                }
            }
            (None, Some(failure))
                if OVER_THE_HEAP_LIMIT.contains(&name.as_str())
                    && failure.kind == FailureKind::Limit
                    && failure.message.ends_with("Heap") => {}
            (None, Some(failure)) => problems.push(format!(
                "{name}: unlisted browser failure {:?} {}: {}",
                failure.kind, failure.code, failure.message
            )),
            (Some((_, label)), Some(failure)) => {
                if failure.kind != FailureKind::Capability || !failure.message.contains(label) {
                    problems.push(format!(
                        "{name}: expected a capability failure naming `{label}`, got {:?} {}: {}",
                        failure.kind, failure.code, failure.message
                    ));
                } else if !output.is_empty() {
                    problems.push(format!(
                        "{name}: capability failure must not run the program"
                    ));
                } else {
                    excluded_seen += 1;
                }
            }
            (Some(_), None) => problems.push(format!(
                "{name}: now runs in the browser; remove it from EXCLUDED"
            )),
        }
    }

    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
    assert_eq!(excluded_seen, EXCLUDED.len());
    assert!(passed > 150, "unexpectedly small corpus: {passed}");
}

#[test]
fn structural_open_template_generic_contract_demo_runs_in_browser() {
    let response = zirk_browser::run(Request {
        api_version: zirk_browser::API_VERSION,
        trace: None,
        package_graph: None,
        source: include_str!("../../../demo/42-uniones-estructurales-y-plantillas-abiertas.zrk")
            .to_owned(),
        virtual_name: "demo/42-uniones-estructurales-y-plantillas-abiertas.zrk".into(),
        limits: None,
    });
    let output = response
        .output
        .iter()
        .map(|event| event.text.as_str())
        .collect::<String>();
    assert_eq!(response.failure, None, "{:?}", response.diagnostics);
    assert_eq!(response.completion, Some(Completion::Completed));
    assert_eq!(output, "number 42\ntext ready\nflag true\nAda:8\n42\n");
}

#[test]
fn object_model_catalog_evidence_exists_and_agrees_with_the_exclusions() {
    #[derive(serde::Deserialize)]
    struct Catalog {
        #[serde(rename = "schemaVersion")]
        schema_version: u32,
        constructs: Vec<Construct>,
    }
    #[derive(serde::Deserialize)]
    struct Construct {
        id: String,
        verdict: String,
        fixtures: Vec<String>,
        corpus: Vec<String>,
    }

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let catalog: Catalog = serde_json::from_str(
        &fs::read_to_string(root.join("oop-catalog.json")).expect("object-model catalog"),
    )
    .expect("valid catalog");
    assert_eq!(catalog.schema_version, 1);

    let mut ids = std::collections::BTreeSet::new();
    let mut problems = Vec::new();
    for construct in &catalog.constructs {
        if !ids.insert(construct.id.clone()) {
            problems.push(format!("{}: duplicate construct id", construct.id));
        }
        for fixture in &construct.fixtures {
            if !root
                .join("fixtures")
                .join(format!("{fixture}.json"))
                .is_file()
            {
                problems.push(format!("{}: missing fixture {fixture}", construct.id));
            }
        }
        for program in &construct.corpus {
            if !corpus_dir().join(format!("{program}.zrk")).is_file() {
                problems.push(format!(
                    "{}: missing corpus program {program}",
                    construct.id
                ));
            }
        }
        let excluded = |program: &String| EXCLUDED.iter().any(|(name, _)| name == program);
        match construct.verdict.as_str() {
            "supported" => {
                if construct.fixtures.is_empty() && construct.corpus.is_empty() {
                    problems.push(format!("{}: supported without evidence", construct.id));
                }
                if let Some(program) = construct.corpus.iter().find(|program| excluded(program)) {
                    problems.push(format!(
                        "{}: supported but its evidence {program} is a browser exclusion",
                        construct.id
                    ));
                }
            }
            "excluded" => {
                if !construct.fixtures.is_empty() || !construct.corpus.iter().all(excluded) {
                    problems.push(format!(
                        "{}: excluded constructs may only cite excluded corpus programs",
                        construct.id
                    ));
                }
            }
            other => problems.push(format!("{}: unknown verdict {other}", construct.id)),
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn fixture_list_covers_every_fixture_file() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut on_disk: Vec<String> = fs::read_dir(root.join("fixtures"))
        .expect("fixtures directory")
        .map(|entry| {
            entry
                .expect("fixture entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.ends_with(".json"))
        .collect();
    on_disk.sort();

    // `FIXTURES` in `src/lib.rs` names each fixture through `include_str!`.
    let library = fs::read_to_string(root.join("src/lib.rs")).expect("browser library source");
    let mut listed: Vec<String> = library
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            line.strip_prefix("include_str!(\"../fixtures/")
                .and_then(|rest| rest.strip_suffix("\"),"))
                .map(str::to_string)
        })
        .collect();
    listed.retain(|name| name.ends_with(".json"));
    listed.sort();
    listed.dedup();
    assert_eq!(on_disk, listed);
}
