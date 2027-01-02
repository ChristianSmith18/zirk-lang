//! Configured server limits against real loopback peers, at each boundary.

use super::*;
use crate::executor::{Executor, await_task, spawn};
use crate::http_limits::ServerLimits;
use crate::http_serve::{Acceptor, Limits, Pending, serve_listener, within};
use crate::network_future::block_on_current;
use crate::network_transport::AcceptError;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

const BOUND: Duration = Duration::from_secs(20);

fn limits() -> ServerLimits {
    ServerLimits::default()
}

/// What the handler received: one entry per call, with its body.
type Seen = Arc<Mutex<Vec<Vec<u8>>>>;

/// Serves the one connection `peer` opens with the HTTP/1.1 or HTTP/2 server.
fn serve<T: Send + 'static>(
    http2: bool,
    limits: ServerLimits,
    handler: impl FnOnce(HttpRequestValues) -> HttpResponseValues + Send + 'static,
    peer: impl FnOnce(SocketAddr) -> T + Send + 'static,
) -> (Result<(), HttpRuntimeError>, T) {
    let _gc_guard = crate::collector::test_support::test_guard();
    within(2 * BOUND, move || {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let peer = std::thread::spawn(move || peer(address));
        let result = Arc::new(Mutex::new(None));
        let report = Arc::clone(&result);
        Executor::new().run_with_root(move || {
            let server = spawn(move || {
                let accepted = block_on_current(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    listener.accept().await.unwrap().0
                })
                .unwrap();
                let io = HttpServerIo::from(accepted);
                let outcome = if http2 {
                    serve_http2_offloaded(
                        io,
                        false,
                        Duration::from_secs(5),
                        Duration::from_secs(5),
                        limits,
                        handler,
                    )
                } else {
                    serve_connection(io, false, Duration::from_secs(5), limits, handler)
                };
                // Whatever happened to the request, the task that served it
                // goes on.
                assert!(!crate::executor::current_task_cancel_requested());
                *report.lock().unwrap() = Some(outcome);
                0
            });
            await_task(server);
            0
        });
        let seen = peer.join().unwrap();
        (result.lock().unwrap().take().unwrap(), seen)
    })
}

fn connect(address: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(Some(BOUND)).unwrap();
    stream.set_write_timeout(Some(BOUND)).unwrap();
    stream
}

/// Everything the server sends until it closes the connection.
fn read_all(stream: &mut (impl Read + ?Sized)) -> String {
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => bytes.extend_from_slice(&chunk[..count]),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Sends `request` and returns the whole answer. The write may fail when the
/// server answers without reading all of it.
fn exchange(address: SocketAddr, request: &[u8]) -> String {
    let mut stream = connect(address);
    let _ = stream.write_all(request);
    read_all(&mut stream)
}

/// Serves one HTTP/1.1 request and returns the answer and the bodies the
/// handler received.
fn answer(limits: ServerLimits, request: Vec<u8>) -> (String, Vec<Vec<u8>>) {
    let seen: Seen = Arc::default();
    let calls = Arc::clone(&seen);
    let (_, response) = serve(
        false,
        limits,
        move |request| {
            calls.lock().unwrap().push(request.body);
            simple_response(200, b"handled")
        },
        move |address| exchange(address, &request),
    );
    let seen = seen.lock().unwrap().clone();
    (response, seen)
}

fn status(response: &str) -> &str {
    response.split(' ').nth(1).unwrap_or("")
}

/// A request with `Host: x` and the given extra fields.
fn get(fields: &[(&str, &str)]) -> Vec<u8> {
    let mut request = String::from("GET / HTTP/1.1\r\nHost: x\r\n");
    for (name, value) in fields {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.into_bytes()
}

fn post(extra: &str, body: &[u8]) -> Vec<u8> {
    let mut request = format!(
        "POST / HTTP/1.1\r\nHost: x\r\n{extra}Content-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    request.extend_from_slice(body);
    request
}

#[test]
fn values_outside_the_documented_ranges_are_refused() {
    let new = |header_bytes, header_count, body, parts, time| {
        ServerLimits::new(header_bytes, header_count, body, parts, time)
    };
    assert_eq!(
        new(65_536, 256, 16_777_216, 256, 30_000),
        Some(ServerLimits::default())
    );
    assert!(new(1, 1, 0, 1, 1).is_some());
    assert!(new(65_536, 256, 16_777_216, 256, 3_600_000).is_some());
    for refused in [
        new(0, 1, 1, 1, 1),
        new(1, 0, 1, 1, 1),
        new(1, 1, 1, 0, 1),
        new(1, 1, 1, 1, 0),
        new(65_537, 1, 1, 1, 1),
        new(1, 257, 1, 1, 1),
        new(1, 1, 16_777_217, 1, 1),
        new(1, 1, 1, 257, 1),
        new(1, 1, 1, 1, 3_600_001),
    ] {
        assert_eq!(refused, None);
    }
}

#[test]
fn http1_header_count_is_limited_at_the_boundary() {
    let limits = ServerLimits {
        header_count: 3,
        ..limits()
    };
    // `Host` counts as one field.
    let (response, seen) = answer(limits, get(&[("a", "1"), ("b", "2")]));
    assert_eq!((status(&response), seen.len()), ("200", 1), "{response}");
    let (response, seen) = answer(limits, get(&[("a", "1"), ("b", "2"), ("c", "3")]));
    assert_eq!((status(&response), seen.len()), ("431", 0), "{response}");
}

#[test]
fn http1_header_bytes_are_limited_at_the_boundary() {
    // `Host: x` is 5 bytes of name and value.
    let limits = ServerLimits {
        header_bytes: 5 + 1 + 100,
        ..limits()
    };
    let (response, _) = answer(limits, get(&[("a", &"v".repeat(100))]));
    assert_eq!(status(&response), "200", "{response}");
    let (response, seen) = answer(limits, get(&[("a", &"v".repeat(101))]));
    assert_eq!((status(&response), seen.len()), ("431", 0), "{response}");
}

#[test]
fn http1_header_blocks_over_the_default_bounds_receive_431() {
    let large = "v".repeat(70 * 1024);
    let (response, seen) = answer(limits(), get(&[("a", &large)]));
    assert_eq!((status(&response), seen.len()), ("431", 0), "{response}");

    let mut endless = b"GET / HTTP/1.1\r\nHost: x\r\na: ".to_vec();
    endless.extend(vec![b'v'; 200 * 1024]);
    let (response, seen) = answer(limits(), endless);
    assert_eq!((status(&response), seen.len()), ("431", 0), "{response}");

    let many: Vec<_> = (0..256).map(|index| format!("x-{index}")).collect();
    let fields: Vec<_> = many.iter().map(|name| (name.as_str(), "1")).collect();
    let (response, seen) = answer(limits(), get(&fields));
    assert_eq!((status(&response), seen.len()), ("431", 0), "{response}");
}

#[test]
fn http1_bodies_are_limited_at_the_boundary() {
    let limits = ServerLimits {
        body_bytes: 1024,
        ..limits()
    };
    let (response, seen) = answer(limits, post("", &[b'a'; 1024]));
    assert_eq!(status(&response), "200", "{response}");
    assert_eq!(seen, vec![vec![b'a'; 1024]]);
    for size in [1025, 2048, 4 * 1024 * 1024] {
        let (response, seen) = answer(limits, post("", &vec![b'a'; size]));
        assert_eq!((status(&response), seen.len()), ("413", 0), "{size}");
        assert!(response.contains("connection: close"), "{response}");
    }
}

#[test]
fn http1_chunked_bodies_and_refusals_leave_nothing_to_read_as_a_request() {
    let limits = ServerLimits {
        body_bytes: 8,
        ..limits()
    };
    let chunked = |size: usize| {
        let mut request =
            b"POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        request.extend(format!("{size:x}\r\n{}\r\n0\r\n\r\n", "a".repeat(size)).into_bytes());
        request.extend(get(&[]));
        request
    };
    let (response, seen) = answer(limits, chunked(8));
    assert_eq!((status(&response), seen.len()), ("200", 1), "{response}");
    assert_eq!(response.matches("HTTP/1.1").count(), 1, "{response}");
    let (response, seen) = answer(limits, chunked(9));
    assert_eq!((status(&response), seen.len()), ("413", 0), "{response}");
    assert_eq!(response.matches("HTTP/1.1").count(), 1, "{response}");
}

#[test]
fn a_peer_that_expects_100_continue_is_refused_before_it_sends_the_body() {
    let limits = ServerLimits {
        body_bytes: 8,
        ..limits()
    };
    let head =
        b"POST / HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: 9\r\n\r\n".to_vec();
    let (response, seen) = answer(limits, head);
    assert_eq!((status(&response), seen.len()), ("413", 0), "{response}");
}

#[test]
fn a_body_announced_over_the_limit_is_refused_without_waiting_for_it() {
    let limits = ServerLimits {
        body_bytes: 8,
        ..limits()
    };
    // The peer sends a part that fits, and then nothing.
    let head = b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 9000\r\n\r\nabcd".to_vec();
    let handler = |_| simple_response(200, b"handled");
    let (_, (response, took)) = serve(false, limits, handler, move |address| {
        let started = std::time::Instant::now();
        (exchange(address, &head), started.elapsed())
    });
    assert_eq!(status(&response), "413", "{response}");
    assert!(took < Duration::from_secs(4), "{took:?}");
}

#[test]
fn a_handler_that_asks_for_them_answers_the_refused_bodies() {
    let limits = ServerLimits {
        body_bytes: 1024,
        multipart_parts: 2,
        forward_refusals: true,
        ..limits()
    };
    let waiting =
        b"POST / HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: 1025\r\n\r\n";
    let coded = post("Content-Encoding: gzip\r\n", &gzip(&[b'a'; 1025]));
    for (request, reason) in [
        (post("", &[b'a'; 1025]), "Request body too large"),
        (
            post("", &vec![b'a'; 20 * 1024 * 1024]),
            "Request body too large",
        ),
        (waiting.to_vec(), "Request body too large"),
        (coded, "Request body too large"),
        (multipart(3), "Too many multipart parts"),
    ] {
        let seen = Arc::new(Mutex::new(None));
        let report = Arc::clone(&seen);
        let (_, response) = serve(
            false,
            limits,
            move |request| {
                *report.lock().unwrap() = Some((request.refusal, request.body.len()));
                simple_response(422, b"refused here")
            },
            move |address| exchange(address, &request),
        );
        assert_eq!(seen.lock().unwrap().take(), Some((Some(reason), 0)));
        // The rest of a body over the fixed bound is not read, so the peer can
        // lose the answer. In every other case it arrives, and nothing follows.
        if !response.is_empty() {
            assert_eq!(status(&response), "422", "{response}");
            assert!(response.contains("connection: close"), "{response}");
        }
    }
    // What is not about the body keeps the answer of the server.
    let (response, seen) = answer(limits, post("Content-Encoding: gzip\r\n", b"not gzip"));
    assert_eq!((status(&response), seen.len()), ("400", 0), "{response}");
}

fn gzip(body: &[u8]) -> Vec<u8> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        use tokio::io::AsyncReadExt;
        let mut encoded = Vec::new();
        async_compression::tokio::bufread::GzipEncoder::new(body)
            .read_to_end(&mut encoded)
            .await
            .unwrap();
        encoded
    })
}

#[test]
fn the_body_limit_applies_to_the_decoded_body() {
    let limits = ServerLimits {
        body_bytes: 1024,
        ..limits()
    };
    let request = |size: usize| post("Content-Encoding: gzip\r\n", &gzip(&vec![b'a'; size]));
    let (response, seen) = answer(limits, request(1024));
    assert_eq!(status(&response), "200", "{response}");
    assert_eq!(seen, vec![vec![b'a'; 1024]]);
    let (response, seen) = answer(limits, request(1025));
    assert_eq!((status(&response), seen.len()), ("413", 0), "{response}");
}

fn multipart(parts: usize) -> Vec<u8> {
    let mut body = String::new();
    for index in 0..parts {
        body.push_str(&format!(
            "--b\r\nContent-Disposition: form-data; name=\"f{index}\"\r\n\r\nv\r\n"
        ));
    }
    body.push_str("--b--\r\n");
    post(
        "Content-Type: multipart/form-data; boundary=b\r\n",
        body.as_bytes(),
    )
}

#[test]
fn multipart_parts_are_limited_at_the_boundary() {
    let lowered = ServerLimits {
        multipart_parts: 2,
        ..limits()
    };
    let (response, seen) = answer(lowered, multipart(2));
    assert_eq!((status(&response), seen.len()), ("200", 1), "{response}");
    let (response, seen) = answer(lowered, multipart(3));
    assert_eq!((status(&response), seen.len()), ("413", 0), "{response}");
    // By default the parser the handler calls keeps the bound, as before.
    let (response, seen) = answer(limits(), multipart(257));
    assert_eq!((status(&response), seen.len()), ("200", 1), "{response}");
    let (response, _) = answer(
        ServerLimits {
            multipart_parts: 255,
            ..limits()
        },
        multipart(257),
    );
    assert_eq!(status(&response), "413", "{response}");
}

/// A handler that waits far longer than any limit used here, and records
/// whether it saw its cancellation.
fn suspended(
    cancelled: Arc<AtomicBool>,
) -> impl FnOnce(HttpRequestValues) -> HttpResponseValues + Send + 'static {
    move |_| {
        crate::executor::sleep(10_000_000_000);
        cancelled.store(
            crate::executor::current_task_cancel_requested(),
            Ordering::SeqCst,
        );
        simple_response(200, b"late")
    }
}

/// A handler that never yields, so it cannot be cancelled.
fn blocking(duration: Duration) -> impl FnOnce(HttpRequestValues) -> HttpResponseValues + Send {
    move |_| {
        std::thread::sleep(duration);
        simple_response(200, b"late")
    }
}

fn short_handler_time() -> ServerLimits {
    ServerLimits {
        handler_timeout: Duration::from_millis(100),
        ..limits()
    }
}

fn expired_over_http1(
    handler: impl FnOnce(HttpRequestValues) -> HttpResponseValues + Send + 'static,
) -> (Result<(), HttpRuntimeError>, String, Duration) {
    let (outcome, (response, elapsed)) = serve(false, short_handler_time(), handler, |address| {
        let started = Instant::now();
        let response = exchange(address, &get(&[]));
        (response, started.elapsed())
    });
    (outcome, response, elapsed)
}

#[test]
fn an_expired_handler_is_cancelled_and_the_peer_receives_503() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let (outcome, response, elapsed) = expired_over_http1(suspended(Arc::clone(&cancelled)));
    assert_eq!(outcome, Err(HttpRuntimeError::Timeout));
    assert_eq!(status(&response), "503", "{response}");
    assert!(!response.contains("late"), "{response}");
    assert!(cancelled.load(Ordering::SeqCst));
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
}

#[test]
fn a_handler_that_waits_for_nothing_expires_as_well() {
    let (outcome, response, elapsed) = expired_over_http1(|_| {
        // Nothing wakes this wait and no timer is armed: only the time limit
        // ends it.
        crate::executor::suspend_current(crate::task::WaitReason::Once);
        simple_response(200, b"late")
    });
    assert_eq!(outcome, Err(HttpRuntimeError::Timeout));
    assert_eq!(status(&response), "503", "{response}");
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
}

#[test]
fn a_handler_that_never_yields_does_not_delay_the_503() {
    let (outcome, response, elapsed) = expired_over_http1(blocking(Duration::from_secs(2)));
    assert_eq!(outcome, Err(HttpRuntimeError::Timeout));
    assert_eq!(status(&response), "503", "{response}");
    assert!(!response.contains("late"), "{response}");
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
}

/// Sends one HTTP/2 request without TLS and returns the status and body.
fn http2_request(
    address: SocketAddr,
    fields: &[(&str, String)],
    body: Vec<u8>,
) -> Option<(u16, Vec<u8>)> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let (mut sender, connection) = hyper::client::conn::http2::handshake(
            hyper_util::rt::TokioExecutor::new(),
            TokioIo::new(stream),
        )
        .await
        .unwrap();
        let driver = tokio::spawn(connection);
        let mut builder = Request::builder()
            .method("POST")
            .uri(format!("http://{address}/"));
        for (name, value) in fields {
            builder = builder.header(*name, value);
        }
        let exchange = async {
            let response = sender
                .send_request(builder.body(Full::new(Bytes::from(body))).unwrap())
                .await
                .ok()?;
            let status = response.status().as_u16();
            let body = response.into_body().collect().await.ok()?.to_bytes();
            Some((status, body.to_vec()))
        };
        let answer = tokio::time::timeout(BOUND, exchange).await.unwrap();
        drop(sender);
        let _ = tokio::time::timeout(Duration::from_secs(2), driver).await;
        answer
    })
}

fn http2_answer(
    limits: ServerLimits,
    fields: Vec<(&'static str, String)>,
    body: Vec<u8>,
) -> (Option<(u16, Vec<u8>)>, usize) {
    let handled = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&handled);
    let (_, answer) = serve(
        true,
        limits,
        move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            simple_response(200, b"handled")
        },
        move |address| http2_request(address, &fields, body),
    );
    (answer, handled.load(Ordering::SeqCst))
}

fn code(answer: &Option<(u16, Vec<u8>)>) -> Option<u16> {
    answer.as_ref().map(|(status, _)| *status)
}

#[test]
fn http2_headers_and_bodies_are_limited_at_the_boundary() {
    let lowered = ServerLimits {
        header_count: 2,
        header_bytes: 64,
        body_bytes: 16,
        ..limits()
    };
    let fields = |count: usize, size: usize| {
        (0..count)
            .map(|index| {
                (
                    ["a", "b", "c"][index],
                    "v".repeat(if index == 0 { size } else { 1 }),
                )
            })
            .collect::<Vec<_>>()
    };
    // Hyper adds `content-length`, 16 bytes of name and value for this body.
    let body = vec![b'x'; 16];
    let (answer, handled) = http2_answer(lowered, fields(1, 47), body.clone());
    assert_eq!((code(&answer), handled), (Some(200), 1));
    let (answer, handled) = http2_answer(lowered, fields(1, 48), body.clone());
    assert_eq!((code(&answer), handled), (Some(431), 0));
    let (answer, handled) = http2_answer(lowered, fields(2, 1), body);
    assert_eq!((code(&answer), handled), (Some(431), 0));
    let (answer, handled) = http2_answer(lowered, fields(1, 1), vec![b'x'; 17]);
    assert_eq!((code(&answer), handled), (Some(413), 0));
}

#[test]
fn http2_expired_handlers_receive_503() {
    for never_yields in [false, true] {
        let (outcome, answer) = serve(
            true,
            short_handler_time(),
            move |request| {
                if never_yields {
                    blocking(Duration::from_secs(1))(request)
                } else {
                    suspended(Arc::default())(request)
                }
            },
            |address| http2_request(address, &[], Vec::new()),
        );
        assert_eq!(outcome, Err(HttpRuntimeError::Timeout), "{never_yields}");
        assert_eq!(code(&answer), Some(503), "{never_yields}");
    }
}

/// Admits `count` connections from a loopback listener and then reads as a
/// shutdown.
struct Admit {
    listener: tokio::net::TcpListener,
    count: AtomicUsize,
}

impl Acceptor for Admit {
    fn accept(
        &self,
        _shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<Pending>, AcceptError> {
        if self.count.fetch_sub(1, Ordering::SeqCst) == 0 {
            return Ok(None);
        }
        let (stream, _) = block_on_current(self.listener.accept()).unwrap().unwrap();
        Ok(Some(Pending::Tcp(stream)))
    }
}

#[test]
fn an_expired_handler_releases_its_slot_and_the_listener_keeps_serving() {
    let _gc_guard = crate::collector::test_support::test_guard();
    within(2 * BOUND, || {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let address = socket.local_addr().unwrap();
        let peer = std::thread::spawn(move || {
            let slow = std::thread::spawn(move || {
                exchange(address, b"GET /slow HTTP/1.1\r\nHost: x\r\n\r\n".as_slice())
            });
            std::thread::sleep(Duration::from_secs(1));
            // Queued behind the only handler slot, within its own time: the
            // slot frees one second before this request expires.
            let queued = exchange(address, &get(&[]));
            (slow.join().unwrap(), queued, exchange(address, &get(&[])))
        });
        Executor::new().run_with_root(move || {
            let server = spawn(move || {
                let listener =
                    block_on_current(
                        async move { tokio::net::TcpListener::from_std(socket).unwrap() },
                    )
                    .unwrap();
                let acceptor = Admit {
                    listener,
                    count: AtomicUsize::new(3),
                };
                let limits = Limits {
                    reuse: false,
                    max_accepted: 3,
                    max_connections: 4,
                    max_handlers: 1,
                    counts_elsewhere: true,
                    shared: false,
                    header_timeout: Duration::from_secs(5),
                    drain_timeout: Duration::from_secs(5),
                    server: ServerLimits {
                        handler_timeout: Duration::from_secs(2),
                        ..ServerLimits::default()
                    },
                };
                let (_keep, never) = tokio::sync::watch::channel(false);
                let served = serve_listener(&acceptor, &limits, never, |request| {
                    if request.url.path() == "/slow" {
                        crate::executor::sleep(10_000_000_000);
                    }
                    simple_response(200, b"ok")
                });
                assert_eq!(served, Ok(3));
                0
            });
            await_task(server);
            0
        });
        let (slow, queued, after) = peer.join().unwrap();
        assert_eq!(status(&slow), "503", "{slow}");
        assert_eq!(status(&queued), "200", "{queued}");
        assert_eq!(status(&after), "200", "{after}");
    });
}

/// Two requests to a server with one place, whose function leaves it as one
/// that goes to another thread does. Says whether both ran at once.
fn overlap_after_leaving(counts_elsewhere: bool) -> bool {
    let (report, result) = std::sync::mpsc::channel();
    within(2 * BOUND, move || {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let address = socket.local_addr().unwrap();
        let peers = [(); 2].map(|()| std::thread::spawn(move || exchange(address, &get(&[]))));
        Executor::new().run_with_root(move || {
            let server = spawn(move || {
                let listener =
                    block_on_current(
                        async move { tokio::net::TcpListener::from_std(socket).unwrap() },
                    )
                    .unwrap();
                let acceptor = Admit {
                    listener,
                    count: AtomicUsize::new(2),
                };
                let limits = Limits {
                    reuse: false,
                    max_accepted: 2,
                    max_connections: 4,
                    max_handlers: 1,
                    counts_elsewhere,
                    shared: false,
                    header_timeout: Duration::from_secs(5),
                    drain_timeout: Duration::from_secs(5),
                    server: ServerLimits::default(),
                };
                let (_keep, never) = tokio::sync::watch::channel(false);
                let inside = Arc::new(AtomicUsize::new(0));
                let served = serve_listener(&acceptor, &limits, never, move |_| {
                    let others = inside.fetch_add(1, Ordering::SeqCst);
                    crate::http_serve::leave_handler_slot();
                    if others != 0 {
                        report.send(true).unwrap();
                    }
                    crate::executor::sleep(500_000_000);
                    inside.fetch_sub(1, Ordering::SeqCst);
                    simple_response(200, b"ok")
                });
                assert_eq!(served, Ok(2));
                0
            });
            await_task(server);
            0
        });
        for peer in peers {
            assert_eq!(status(&peer.join().unwrap()), "200");
        }
    });
    result.try_recv().is_ok()
}

#[test]
fn a_handler_that_leaves_for_another_thread_frees_its_place() {
    let _gc_guard = crate::collector::test_support::test_guard();
    assert!(overlap_after_leaving(false));
}

#[test]
fn a_chosen_number_of_handlers_counts_the_ones_on_other_threads() {
    let _gc_guard = crate::collector::test_support::test_guard();
    assert!(!overlap_after_leaving(true));
}

fn upgrade(extra: &str) -> Vec<u8> {
    format!(
        "GET /socket HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{extra}\r\n"
    )
    .into_bytes()
}

#[test]
fn websocket_upgrades_are_held_to_the_header_limits() {
    for (lowered, extra) in [
        (
            ServerLimits {
                header_count: 5,
                ..limits()
            },
            "X-One-More: 1\r\n".to_owned(),
        ),
        (limits(), format!("X-Large: {}\r\n", "v".repeat(70 * 1024))),
    ] {
        let _gc_guard = crate::collector::test_support::test_guard();
        within(2 * BOUND, move || {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let address = listener.local_addr().unwrap();
            let peer = std::thread::spawn(move || exchange(address, &upgrade(&extra)));
            Executor::new().run_with_root(move || {
                let server = spawn(move || {
                    let accepted = block_on_current(async move {
                        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                        listener.accept().await.unwrap().0
                    })
                    .unwrap();
                    let policy = zirk_runtime_core::http_websocket::WebSocketAcceptPolicy::new(
                        &[],
                        true,
                        &[],
                    )
                    .unwrap();
                    let outcome = serve_websocket_with_limits(
                        HttpServerIo::from(accepted),
                        "/socket",
                        policy,
                        1,
                        DEFAULT_HTTP_SERVER_TIMEOUTS,
                        lowered,
                        |_| panic!("a refused upgrade never reaches the handler"),
                    );
                    assert!(outcome.is_err(), "{outcome:?}");
                    0
                });
                await_task(server);
                0
            });
            let response = peer.join().unwrap();
            assert_eq!(status(&response), "431", "{response}");
        });
    }
}

/// Runs `scenario` as the root task, failing instead of hanging.
fn as_root(scenario: impl FnOnce() + Send + 'static) {
    let _gc_guard = crate::collector::test_support::test_guard();
    within(BOUND, move || {
        Executor::new().run_with_root(move || {
            scenario();
            0
        });
    });
}

fn until_terminal(task: crate::task::TaskId) {
    while !crate::executor::task_is_terminal(task) {
        crate::executor::sleep(1_000_000);
    }
}

#[test]
fn a_cancelled_task_stops_waiting_for_a_handler() {
    as_root(|| {
        let finished = Arc::new(AtomicBool::new(false));
        let report = Arc::clone(&finished);
        let observed = Arc::new(AtomicBool::new(false));
        let saw = Arc::clone(&observed);
        let waiter = spawn(move || {
            let (running, ended) = tokio::sync::oneshot::channel();
            let child = spawn(move || {
                let _running: tokio::sync::oneshot::Sender<()> = running;
                crate::executor::sleep(10_000_000_000);
                saw.store(
                    crate::executor::current_task_cancel_requested(),
                    Ordering::SeqCst,
                );
                // A handler can take a while to end once cancelled.
                for _ in 0..50 {
                    crate::executor::yield_now();
                }
                0
            });
            join_handler_task(child, ended);
            assert!(crate::executor::task_is_terminal(child));
            report.store(true, Ordering::SeqCst);
            0
        });
        crate::executor::sleep(20_000_000);
        crate::executor::cancel_current(waiter);
        until_terminal(waiter);
        assert!(finished.load(Ordering::SeqCst));
        assert!(observed.load(Ordering::SeqCst));
    });
}

#[test]
fn an_inner_coding_layer_over_the_limit_is_413_in_every_protocol() {
    let body = super::coding_tests::empty_over_the_limit();
    let (response, seen) = answer(limits(), post("Content-Encoding: gzip, gzip\r\n", &body));
    assert_eq!((status(&response), seen.len()), ("413", 0), "{response}");
    let (answer, handled) = http2_answer(
        limits(),
        vec![("content-encoding", "gzip, gzip".to_owned())],
        body,
    );
    assert_eq!((code(&answer), handled), (Some(413), 0));
}

/// The deadlines the WebSocket servers under test run with.
fn session_timeouts() -> HttpTimeouts {
    HttpTimeouts {
        response_headers: Duration::from_secs(2),
        response_idle: Duration::from_secs(3),
        ..DEFAULT_HTTP_SERVER_TIMEOUTS
    }
}

trait Peer: Read + Write {}

impl<T: Read + Write> Peer for T {}

/// Connects to a server that may not be listening yet and, for HTTP/2,
/// completes the TLS handshake that selects it.
fn open_peer(address: SocketAddr, http2: bool) -> Box<dyn Peer> {
    use tokio_rustls::rustls;
    let started = Instant::now();
    let mut socket = loop {
        match TcpStream::connect(address) {
            Ok(socket) => break socket,
            Err(error) => assert!(started.elapsed() < BOUND, "{error}"),
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    socket.set_read_timeout(Some(BOUND)).unwrap();
    socket.set_write_timeout(Some(BOUND)).unwrap();
    if !http2 {
        return Box::new(socket);
    }
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(rustls::pki_types::CertificateDer::from(
            include_bytes!("../testdata/tls-loopback-root.der").to_vec(),
        ))
        .unwrap();
    let mut config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let name = rustls::pki_types::ServerName::IpAddress(address.ip().into());
    let mut connection = rustls::ClientConnection::new(Arc::new(config), name).unwrap();
    while connection.is_handshaking() {
        connection.complete_io(&mut socket).unwrap();
    }
    Box::new(rustls::StreamOwned::new(connection, socket))
}

/// Serves the one WebSocket session `peer` opens, reading messages until it
/// ends, and returns the outcome, its duration and what the peer saw.
fn websocket<T: Send + 'static>(
    http2: bool,
    peer: impl FnOnce(Box<dyn Peer>) -> T + Send + 'static,
) -> (Result<(), HttpRuntimeError>, Duration, T) {
    let _gc_guard = crate::collector::test_support::test_guard();
    within(2 * BOUND, move || {
        let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = reserved.local_addr().unwrap();
        drop(reserved);
        let grant = zirk_runtime_core::network_policy::EffectiveNetworkGrant::from_verified_scopes(
            [format!("https://{address}")],
            [address.to_string()],
        )
        .unwrap();
        let config = crate::network_transport::TlsServerConfig::from_der(
            vec![include_bytes!("../testdata/tls-loopback-cert.der").to_vec()],
            include_bytes!("../testdata/tls-loopback-key.der").to_vec(),
            false,
        )
        .unwrap()
        .with_alpn_protocols(vec![b"h2".to_vec()]);
        let peer = std::thread::spawn(move || peer(open_peer(address, http2)));
        let result = Arc::new(Mutex::new(None));
        let report = Arc::clone(&result);
        Executor::new().run_with_root(move || {
            let server = spawn(move || {
                let stream: HttpServerIo = if http2 {
                    crate::network_transport::TlsListener::bind(address, &grant, config)
                        .unwrap()
                        .accept()
                        .unwrap()
                        .0
                        .into()
                } else {
                    block_on_current(async move {
                        let listener = tokio::net::TcpListener::bind(address).await.unwrap();
                        listener.accept().await.unwrap().0
                    })
                    .unwrap()
                    .into()
                };
                let policy =
                    zirk_runtime_core::http_websocket::WebSocketAcceptPolicy::new(&[], true, &[])
                        .unwrap();
                let serve = if http2 {
                    serve_http2_websocket_with_limits
                } else {
                    serve_websocket_with_limits
                };
                let started = Instant::now();
                let outcome = serve(
                    stream,
                    "/socket",
                    policy,
                    8,
                    session_timeouts(),
                    limits(),
                    |mut socket: HttpWebSocket| {
                        while socket.receive(session_timeouts().response_idle)?.is_some() {}
                        Ok(())
                    },
                );
                *report.lock().unwrap() = Some((outcome, started.elapsed()));
                0
            });
            await_task(server);
            0
        });
        let seen = peer.join().unwrap();
        let (outcome, elapsed) = result.lock().unwrap().take().unwrap();
        (outcome, elapsed, seen)
    })
}

/// A masked client frame with an all-zero key.
fn client_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x80 | opcode, 0x80 | payload.len() as u8, 0, 0, 0, 0];
    frame.extend_from_slice(payload);
    frame
}

fn trickle(stream: &mut (impl Write + ?Sized), bytes: &[u8]) {
    for part in bytes.chunks(bytes.len().div_ceil(5)) {
        stream.write_all(part).unwrap();
        stream.flush().unwrap();
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// Sends `sent` and then nothing, without closing.
fn silent_after(sent: Vec<u8>) -> impl FnOnce(Box<dyn Peer>) -> String {
    move |mut stream| {
        stream.write_all(&sent).unwrap();
        stream.flush().unwrap();
        read_all(&mut stream)
    }
}

#[test]
fn a_websocket_peer_that_stops_before_or_after_the_upgrade_is_disconnected() {
    let whole = upgrade("");
    for sent in [Vec::new(), whole[..40].to_vec(), whole] {
        let (outcome, elapsed, _) = websocket(false, silent_after(sent.clone()));
        assert!(outcome.is_err(), "{sent:?}");
        assert!(elapsed < Duration::from_secs(12), "{elapsed:?}");
    }
}

#[test]
fn a_slow_websocket_peer_completes_its_session() {
    let (outcome, _, response) = websocket(false, |mut stream| {
        trickle(&mut *stream, &upgrade(""));
        trickle(&mut *stream, &client_frame(1, b"slow but here"));
        trickle(&mut *stream, &client_frame(8, &1000u16.to_be_bytes()));
        read_all(&mut stream)
    });
    assert_eq!(outcome, Ok(()));
    assert_eq!(status(&response), "101", "{response}");
}

/// The preface, SETTINGS and an extended CONNECT for `path`.
fn connect_request(path: &str) -> Vec<u8> {
    fn literal(block: &mut Vec<u8>, name: &str, value: &str) {
        block.push(0);
        for text in [name, value] {
            block.push(text.len() as u8);
            block.extend(text.bytes());
        }
    }
    let mut block = Vec::new();
    literal(&mut block, ":method", "CONNECT");
    literal(&mut block, ":protocol", "websocket");
    literal(&mut block, ":scheme", "http");
    literal(&mut block, ":path", path);
    literal(&mut block, ":authority", "localhost");
    literal(&mut block, "sec-websocket-version", "13");
    let mut bytes = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
    bytes.extend([0, 0, 0, 4, 0, 0, 0, 0, 0]);
    bytes.extend(&(block.len() as u32).to_be_bytes()[1..]);
    // HEADERS with END_HEADERS on stream 1.
    bytes.extend([1, 4, 0, 0, 0, 1]);
    bytes.extend(block);
    bytes
}

#[test]
fn an_http2_websocket_peer_that_stops_at_any_step_is_disconnected() {
    let preface = connect_request("/socket")[..33].to_vec();
    for sent in [
        Vec::new(),
        preface,
        connect_request("/elsewhere"),
        connect_request("/socket"),
    ] {
        let (outcome, elapsed, _) = websocket(true, silent_after(sent.clone()));
        assert_ne!(outcome, Err(HttpRuntimeError::InvalidRequest), "{sent:?}");
        assert!(elapsed < Duration::from_secs(15), "{elapsed:?} {outcome:?}");
    }
}

#[test]
fn a_slow_http2_websocket_peer_completes_its_session() {
    let (outcome, _, received) = websocket(true, |mut stream| {
        trickle(&mut *stream, &connect_request("/socket"));
        for frame in [
            client_frame(1, b"slow but here"),
            client_frame(8, &1000u16.to_be_bytes()),
        ] {
            let mut data = (frame.len() as u32).to_be_bytes()[1..].to_vec();
            // DATA on stream 1; the close frame ends it.
            data.extend([0, u8::from(frame[0] == 0x88), 0, 0, 0, 1]);
            data.extend(frame);
            trickle(&mut *stream, &data);
        }
        read_all(&mut *stream)
    });
    assert_eq!(outcome, Ok(()), "{received:?}");
}
