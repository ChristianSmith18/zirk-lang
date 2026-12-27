//! Opt-in measurements for framework metadata generation, graph aggregation,
//! generated DI, and HTTP route dispatch.
//!
//! Run with `cargo test -p zirk-cli --test framework_performance_bench --release
//! -- --ignored --nocapture`. Loopback timings include TCP and HTTP parsing;
//! they are not claims about isolated function-call latency.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct TrackingAllocator;

static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static ALLOCATOR: TrackingAllocator = TrackingAllocator;

unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            record_allocation(layout.size());
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
        LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let resized = unsafe { System.realloc(pointer, layout, new_size) };
        if !resized.is_null() {
            let old_size = layout.size();
            if new_size >= old_size {
                record_allocation(new_size - old_size);
            } else {
                LIVE_BYTES.fetch_sub(old_size - new_size, Ordering::Relaxed);
            }
        }
        resized
    }
}

fn record_allocation(bytes: usize) {
    let live = LIVE_BYTES.fetch_add(bytes, Ordering::Relaxed) + bytes;
    let mut peak = PEAK_BYTES.load(Ordering::Relaxed);
    while live > peak {
        match PEAK_BYTES.compare_exchange_weak(peak, live, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(current) => peak = current,
        }
    }
}

fn peak_delta_bytes(action: impl FnOnce()) -> usize {
    let baseline = LIVE_BYTES.load(Ordering::Relaxed);
    PEAK_BYTES.store(baseline, Ordering::Relaxed);
    action();
    PEAK_BYTES.load(Ordering::Relaxed).saturating_sub(baseline)
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let id = format!("framework_perf_{}_{}", std::process::id(), nonce);
        let path = std::env::temp_dir().join(id);
        fs::create_dir_all(&path).expect("create benchmark workspace");
        Self(path)
    }

    fn copy_demo(&self, demo: &Path) -> PathBuf {
        let target = self.0.join(demo.file_name().unwrap());
        fs::create_dir_all(target.join("src")).expect("create copied demo source root");
        fs::copy(demo.join(".zkinit"), target.join(".zkinit")).expect("copy project manifest");
        for entry in fs::read_dir(demo.join("src")).expect("read demo sources") {
            let entry = entry.expect("demo source entry");
            if entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "zrk")
            {
                fs::copy(entry.path(), target.join("src").join(entry.file_name()))
                    .expect("copy demo source");
            }
        }
        target
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "opt-in release benchmark for framework generation, DI, and route dispatch"]
fn benchmark_framework_generation_aggregation_di_and_route_dispatch() {
    const BATCH: usize = 500;
    const SAMPLES: usize = 5;
    let temp = TempDir::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo");
    let generated = temp.copy_demo(&root.join("63-nestjs-modules"));
    let entity_project = temp.copy_demo(&root.join("64-spring-service"));

    let cold_started = Instant::now();
    let cold_metadata_peak_bytes = peak_delta_bytes(|| {
        let frontend = zirk_cli::frontend::run_frontend(&generated.join(".zkinit"), &mut sink())
            .expect("cold framework frontend");
        let descriptor_bytes = frontend
            .framework_metadata_graph
            .iter()
            .map(|record| format!("{:?}", record.descriptor).len())
            .sum::<usize>();
        let counts = (
            descriptor_bytes,
            frontend.framework_metadata_graph.len(),
            frontend.provider_plan.construction_order.len(),
            frontend.route_parameter_bindings.len(),
        );
        std::hint::black_box(frontend);
        COUNTS.with(|slot| *slot.borrow_mut() = Some(counts));
    });
    let cold_ns = cold_started.elapsed().as_nanos();
    let (metadata_bytes, metadata_count, providers, routes) =
        COUNTS.with(|slot| slot.borrow_mut().take().expect("frontend counts"));
    let warm_started = Instant::now();
    let warm_peak_bytes = peak_delta_bytes(|| {
        let frontend = zirk_cli::frontend::run_frontend(&generated.join(".zkinit"), &mut sink())
            .expect("warm framework frontend");
        assert_eq!(frontend.framework_metadata_graph.len(), metadata_count);
        assert_eq!(frontend.provider_plan.construction_order.len(), providers);
        std::hint::black_box(frontend);
    });
    let warm_ns = warm_started.elapsed().as_nanos();

    let entity_started = Instant::now();
    let entity_peak_bytes = peak_delta_bytes(|| {
        let frontend =
            zirk_cli::frontend::run_frontend(&entity_project.join("src/entity.zrk"), &mut sink())
                .expect("persistence metadata and generated adapter");
        assert_eq!(frontend.persistence_mapping_maps.len(), 2);
        let generated_source = frontend
            .sources
            .files()
            .find(|(_, source)| {
                source
                    .name()
                    .ends_with("zirk_framework_persistence_generated.zrk")
            })
            .map(|(_, source)| source.text().to_owned())
            .expect("generated persistence adapter");
        assert!(generated_source.contains("_zirk_to_row_"));
        std::hint::black_box(generated_source);
    });
    let entity_ns = entity_started.elapsed().as_nanos();

    let manual = temp.0.join("manual-route");
    fs::create_dir_all(manual.join("src")).expect("create manual route project");
    fs::write(manual.join(".zkinit"), ".zkinit placeholder").expect("write manual route manifest");
    fs::write(
        manual.join("src/main.zrk"),
        r#"import { HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer } from std.http;
fn catalog(request: HTTPRequest, parameters: HTTPRouteParameters): HTTPResponse { return HTTPResponse.from_text(200, "catalog"); }
fn main(): Void { mut router: HTTPRouter = HTTPRouter(); _ = router.route(HTTPMethod.Post, "/catalog", catalog); match HTTPServer.bind("tcp://127.0.0.1:18764") { Error(_) => {} Ok(listener) => { _ = router.serve(listener, 2500); } } }
main();
"#,
    )
    .expect("write handwritten route source");
    fs::write(
        manual.join(".zkinit"),
        "project { name: \"bench.manual.route\"; version: \"1.0.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { network.listen; }\n",
    )
    .expect("write manual project manifest");

    let generated_samples = run_route_batches(&generated, 18763, BATCH, SAMPLES, true);
    let manual_samples = run_route_batches(&manual, 18764, BATCH, SAMPLES, false);
    println!(
        "CONTEXT benchmark=framework_generation_aggregation_di_route host={}-{} batches={SAMPLES} requests_per_batch={BATCH} allocator=tracked_system_allocator",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!(
        "BENCH name=framework_frontend_cold metadata_records={metadata_count} providers={providers} route_bindings={routes} descriptor_bytes={metadata_bytes} peak_alloc_delta_bytes={cold_metadata_peak_bytes} elapsed_ns={cold_ns}"
    );
    println!(
        "BENCH name=framework_frontend_warm metadata_records={metadata_count} providers={providers} route_bindings={routes} peak_alloc_delta_bytes={warm_peak_bytes} elapsed_ns={warm_ns}"
    );
    println!(
        "BENCH name=persistence_mapping_generation fields=2 peak_alloc_delta_bytes={entity_peak_bytes} elapsed_ns={entity_ns}"
    );
    print_samples("generated_di_route_loopback", &generated_samples);
    print_samples("handwritten_route_loopback", &manual_samples);
    println!(
        "LIMITS note=loopback_samples_include_tcp_and_http_parse; frontend_memory_is_peak_live_allocation_delta_not_rss; framework_limits_are_defined_by_source_and_generator_budgets"
    );
}

thread_local! {
    static COUNTS: std::cell::RefCell<Option<(usize, usize, usize, usize)>> = const { std::cell::RefCell::new(None) };
}

fn sink() -> zirk_diagnostics::DiagnosticSink {
    zirk_diagnostics::DiagnosticSink::new()
}

fn run_route_batches(
    project: &Path,
    port: u16,
    batch: usize,
    samples: usize,
    generated: bool,
) -> Vec<Duration> {
    let address = std::net::TcpListener::bind(("127.0.0.1", port))
        .expect("reserve benchmark listener address")
        .local_addr()
        .unwrap();
    let home = project.with_file_name(format!(
        "{}-home",
        project.file_name().unwrap().to_string_lossy()
    ));
    fs::create_dir_all(&home).expect("create benchmark user state");
    let mut main = fs::read_to_string(project.join("src/main.zrk")).unwrap();
    if generated {
        main = main
            .replace("127.0.0.1:18763", &address.to_string())
            .replace(
                "router.serve(listener, 2)",
                &format!("router.serve(listener, {})", batch * samples),
            );
    } else {
        main = main.replace("127.0.0.1:18764", &address.to_string());
    }
    fs::write(project.join("src/main.zrk"), main).expect("set benchmark address");
    seed_exact_listen_consent(project, &home, &address.to_string());
    let mut child = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(["run", "."])
        .current_dir(project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start benchmark server");

    let deadline = Instant::now() + Duration::from_secs(180);
    let mut first = None;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().expect("poll benchmark server") {
            let output = child.wait_with_output().expect("collect startup failure");
            panic!(
                "server exited before listening ({status}): {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        match std::net::TcpStream::connect_timeout(&address, Duration::from_millis(50)) {
            Ok(stream) => {
                first = Some(stream);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(error) => panic!("connect to benchmark server: {error}"),
        }
    }
    let mut first = Some(first.expect("benchmark listener startup deadline"));
    let mut samples = Vec::with_capacity(samples);
    for sample in 0..samples.capacity() {
        let started = Instant::now();
        for _ in 0..batch {
            let mut stream = first.take().unwrap_or_else(|| connect(address));
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            stream
                .write_all(b"POST /catalog HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer demo\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                .expect("send benchmark request");
            let mut response = String::new();
            stream
                .read_to_string(&mut response)
                .expect("read benchmark response");
            assert!(response.starts_with("HTTP/1.1 200"), "{response}");
            if generated {
                assert!(response.contains("catalog:"), "{response}");
            } else {
                assert!(response.ends_with("catalog"), "{response}");
            }
        }
        samples.push(started.elapsed());
        println!(
            "SAMPLE route={} batch={} elapsed_ns={}",
            if generated {
                "generated"
            } else {
                "handwritten"
            },
            sample,
            samples.last().unwrap().as_nanos()
        );
    }
    let output = child
        .wait_with_output()
        .expect("wait for bounded benchmark server");
    assert!(
        output.status.success(),
        "server failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = fs::remove_dir_all(home);
    samples
}

fn connect(address: std::net::SocketAddr) -> std::net::TcpStream {
    std::net::TcpStream::connect_timeout(&address, Duration::from_secs(5))
        .expect("connect benchmark request")
}

fn seed_exact_listen_consent(project: &Path, home: &Path, address: &str) {
    use zirk_runtime_core::permission_grant::SignedPermissionGrant;

    let runtime = zirk_cli::approvals::runtime_environment_for_path(project)
        .expect("project runtime identity")
        .expect("manifest runtime identity");
    let security = home.join(".local/share/zirk/security");
    let approvals = security.join("approvals");
    fs::create_dir_all(&approvals).expect("create approval directory");
    let key = [0x5a; 32];
    fs::write(security.join("permissions.key"), key).expect("write test key");
    let scopes = application_scopes(zirk_runtime_core::permission_grant::ResourceScopes {
        network_listen: [address.to_owned()].into(),
        ..Default::default()
    });
    let signed = SignedPermissionGrant::sign(
        runtime["ZIRK_RUNTIME_PROJECT_ID"].clone(),
        runtime["ZIRK_RUNTIME_MANIFEST_DIGEST"].clone(),
        scopes,
        &key,
    )
    .expect("sign exact benchmark consent");
    let grant_path = approvals.join(format!("{}.json", runtime["ZIRK_RUNTIME_PROJECT_ID"]));
    fs::write(
        grant_path,
        signed.encode().expect("encode benchmark consent"),
    )
    .expect("write benchmark consent");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            security.join("permissions.key"),
            fs::Permissions::from_mode(0o600),
        )
        .expect("protect benchmark key");
    }
}

fn print_samples(name: &str, samples: &[Duration]) {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    println!(
        "BENCH name={name} samples={} min_ns={} median_ns={} max_ns={} requests_per_sample=500",
        samples.len(),
        sorted.first().unwrap().as_nanos(),
        sorted[sorted.len() / 2].as_nanos(),
        sorted.last().unwrap().as_nanos()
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
