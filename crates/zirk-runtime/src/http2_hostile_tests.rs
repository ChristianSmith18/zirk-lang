//! HTTP/2 servers against peers that do not follow the protocol's intent.
//! Every peer is a loopback thread writing raw frames.

use super::*;
use crate::executor::{Executor, await_task, spawn};
use crate::network_future::block_on_current;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const RST_STREAM: u8 = 3;
const SETTINGS: u8 = 4;
const GOAWAY: u8 = 7;
const WINDOW_UPDATE: u8 = 8;
const PING: u8 = 6;
const CONTINUATION: u8 = 9;
const END_STREAM: u8 = 1;
const END_HEADERS: u8 = 4;

/// No single scenario may take longer than this.
const BOUND: Duration = Duration::from_secs(20);
/// The total body and response deadline the servers under test run with.
const TRANSFER: Duration = Duration::from_secs(3);

fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut bytes = (payload.len() as u32).to_be_bytes()[1..].to_vec();
    bytes.extend([kind, flags]);
    bytes.extend(stream.to_be_bytes());
    bytes.extend(payload);
    bytes
}

/// `:method`, `:scheme http`, `:path /` and `:authority localhost`.
fn request_block(post: bool) -> Vec<u8> {
    let mut block = vec![if post { 0x83 } else { 0x82 }, 0x86, 0x84, 0x01, 9];
    block.extend(b"localhost");
    block
}

fn open_connection(stream: &mut TcpStream, settings: &[u8]) {
    stream
        .write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
        .unwrap();
    stream.write_all(&frame(SETTINGS, 0, 0, settings)).unwrap();
}

/// The frames the server sends until it closes the connection, or until it
/// has been quiet for `quiet`.
fn read_frames(stream: &mut TcpStream, quiet: Duration) -> (Vec<(u8, u32, Vec<u8>)>, bool) {
    // macOS refuses options on a connection the peer already closed; reading
    // it then returns at once.
    if let Err(error) = stream.set_read_timeout(Some(quiet)) {
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }
    let mut bytes = Vec::new();
    let mut chunk = [0; 16 * 1024];
    let started = Instant::now();
    let closed = loop {
        match stream.read(&mut chunk) {
            Ok(0) => break true,
            Ok(count) => bytes.extend_from_slice(&chunk[..count]),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break false;
            }
            Err(_) => break true,
        }
        if started.elapsed() > BOUND {
            break false;
        }
    };
    let mut frames = Vec::new();
    let mut rest = bytes.as_slice();
    while rest.len() >= 9 {
        let length = u32::from_be_bytes([0, rest[0], rest[1], rest[2]]) as usize;
        if rest.len() < 9 + length {
            break;
        }
        let stream_id = u32::from_be_bytes(rest[5..9].try_into().unwrap()) & 0x7fff_ffff;
        frames.push((rest[3], stream_id, rest[9..9 + length].to_vec()));
        rest = &rest[9 + length..];
    }
    (frames, closed)
}

struct Served {
    outcome: Result<(), HttpRuntimeError>,
    handled: usize,
    elapsed: Duration,
}

/// Serves the connection `peer` opens, with room for `max_requests` requests,
/// answering each with `body_bytes` bytes.
fn serve<T: Send + 'static>(
    max_requests: u64,
    header_timeout: Duration,
    body_bytes: usize,
    peer: impl FnOnce(TcpStream) -> T + Send + 'static,
) -> (Served, T) {
    serve_handling(
        max_requests,
        header_timeout,
        None,
        move |_| simple_response(200, &vec![b'x'; body_bytes]),
        peer,
    )
}

/// As [`serve`], with a handler, and optionally with small socket buffers so
/// that a peer that does not read soon stops the server's writes.
fn serve_handling<T: Send + 'static>(
    max_requests: u64,
    header_timeout: Duration,
    socket_buffer: Option<usize>,
    respond: impl Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + 'static,
    peer: impl FnOnce(TcpStream) -> T + Send + 'static,
) -> (Served, T) {
    let _gc_guard = crate::collector::test_support::test_guard();
    crate::http_serve::within(2 * BOUND, move || {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let peer = std::thread::spawn(move || {
            let stream = TcpStream::connect(address).unwrap();
            stream.set_write_timeout(Some(BOUND)).unwrap();
            if let Some(size) = socket_buffer {
                socket2::SockRef::from(&stream)
                    .set_recv_buffer_size(size)
                    .unwrap();
            }
            peer(stream)
        });
        let handled = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&handled);
        let result = Arc::new(std::sync::Mutex::new(None));
        let report = Arc::clone(&result);
        Executor::new().run_with_root(move || {
            let server = spawn(move || {
                let accepted = block_on_current(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    listener.accept().await.unwrap().0
                })
                .unwrap();
                if let Some(size) = socket_buffer {
                    socket2::SockRef::from(&accepted)
                        .set_send_buffer_size(size)
                        .unwrap();
                }
                let handler = move |request| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    respond(request)
                };
                let started = Instant::now();
                let io = HttpServerIo::from(accepted);
                let outcome = if max_requests == 1 {
                    serve_http2_offloaded(
                        io,
                        false,
                        header_timeout,
                        TRANSFER,
                        Default::default(),
                        handler,
                    )
                } else {
                    serve_http2_many_offloaded(
                        io,
                        false,
                        max_requests,
                        HttpTimeouts {
                            response_headers: header_timeout,
                            response_idle: TRANSFER,
                            ..DEFAULT_HTTP_SERVER_TIMEOUTS
                        },
                        TRANSFER,
                        Default::default(),
                        None,
                        handler,
                    )
                };
                *report.lock().unwrap() = Some((outcome, started.elapsed()));
                0
            });
            await_task(server);
            0
        });
        let seen = peer.join().unwrap();
        let (outcome, elapsed) = result.lock().unwrap().take().unwrap();
        let served = Served {
            outcome,
            handled: handled.load(Ordering::SeqCst),
            elapsed,
        };
        (served, seen)
    })
}

#[test]
fn rapid_stream_resets_close_the_connection() {
    let (served, (frames, closed)) = serve(100_000, BOUND, 2, |mut stream| {
        open_connection(&mut stream, &[]);
        let mut flood = Vec::new();
        for index in 0..5_000u32 {
            let id = index * 2 + 1;
            flood.extend(frame(
                HEADERS,
                END_STREAM | END_HEADERS,
                id,
                &request_block(false),
            ));
            flood.extend(frame(RST_STREAM, 0, id, &8u32.to_be_bytes()));
        }
        // The server may close before the whole flood is written.
        let _ = stream.write_all(&flood);
        read_frames(&mut stream, Duration::from_secs(5))
    });
    assert!(
        closed || frames.iter().any(|(kind, ..)| *kind == GOAWAY),
        "the flooding peer was not cut off"
    );
    assert!(served.handled < 200, "{} handlers ran", served.handled);
    assert!(served.elapsed < BOUND, "{:?}", served.elapsed);
}

#[test]
fn endless_continuation_frames_close_the_connection() {
    let (served, written) = serve(1, Duration::from_secs(5), 2, |mut stream| {
        open_connection(&mut stream, &[]);
        stream
            .write_all(&frame(HEADERS, END_STREAM, 1, &request_block(false)))
            .unwrap();
        // A literal header without indexing, repeated in every frame.
        let mut header = vec![0x00, 1, b'a', 100];
        header.extend([b'v'; 100]);
        let continuation = frame(CONTINUATION, 0, 1, &header.repeat(150));
        let mut written = 0usize;
        while written < 64 * 1024 * 1024 && stream.write_all(&continuation).is_ok() {
            written += continuation.len();
        }
        written
    });
    assert!(
        written < 64 * 1024 * 1024,
        "the server kept reading headers"
    );
    assert_eq!(served.handled, 0);
    assert!(served.elapsed < BOUND, "{:?}", served.elapsed);
}

#[test]
fn oversized_header_lists_never_reach_the_handler() {
    let (served, (frames, _)) = serve(1, Duration::from_secs(2), 2, |mut stream| {
        open_connection(&mut stream, &[]);
        let mut block = request_block(false);
        for _ in 0..400 {
            block.extend([0x00, 1, b'a', 100]);
            block.extend([b'v'; 100]);
        }
        let mut bytes = Vec::new();
        let chunks: Vec<&[u8]> = block.chunks(16_000).collect();
        for (index, chunk) in chunks.iter().enumerate() {
            let last = if index + 1 == chunks.len() {
                END_HEADERS
            } else {
                0
            };
            bytes.extend(if index == 0 {
                frame(HEADERS, END_STREAM | last, 1, chunk)
            } else {
                frame(CONTINUATION, last, 1, chunk)
            });
        }
        let _ = stream.write_all(&bytes);
        read_frames(&mut stream, Duration::from_secs(4))
    });
    assert!(
        frames
            .iter()
            .any(|(kind, ..)| matches!(*kind, HEADERS | RST_STREAM | GOAWAY)),
        "no refusal was sent"
    );
    assert_eq!(served.handled, 0);
    assert!(served.elapsed < BOUND, "{:?}", served.elapsed);
}

#[test]
fn a_peer_that_never_reads_a_large_response_is_dropped() {
    let (served, stream) = serve(1, BOUND, 8 * 1024 * 1024, |mut stream| {
        // The largest windows the protocol allows, so only the socket stalls.
        let mut settings = vec![0, 4];
        settings.extend(0x7fff_ffffu32.to_be_bytes());
        open_connection(&mut stream, &settings);
        stream
            .write_all(&frame(WINDOW_UPDATE, 0, 0, &0x7fff_0000u32.to_be_bytes()))
            .unwrap();
        stream
            .write_all(&frame(
                HEADERS,
                END_STREAM | END_HEADERS,
                1,
                &request_block(false),
            ))
            .unwrap();
        // Kept open and unread until the server has returned.
        stream
    });
    drop(stream);
    assert_eq!(served.handled, 1);
    assert!(served.outcome.is_err(), "{:?}", served.outcome);
    assert!(served.elapsed < BOUND, "{:?}", served.elapsed);
}

#[test]
fn streams_beyond_the_concurrency_limit_are_refused() {
    let (served, (frames, _)) = serve(100_000, BOUND, 2, |mut stream| {
        open_connection(&mut stream, &[]);
        // Let the server announce its limit before opening streams past it.
        std::thread::sleep(Duration::from_millis(200));
        for index in 0..100u32 {
            if stream
                .write_all(&frame(
                    HEADERS,
                    END_HEADERS,
                    index * 2 + 1,
                    &request_block(true),
                ))
                .is_err()
            {
                break;
            }
        }
        read_frames(&mut stream, Duration::from_secs(3))
    });
    let refused = frames
        .iter()
        .filter(|(kind, ..)| *kind == RST_STREAM)
        .count();
    assert!(
        refused >= 92 || frames.iter().any(|(kind, ..)| *kind == GOAWAY),
        "only {refused} streams were refused"
    );
    assert_eq!(served.handled, 0);
    assert!(served.elapsed < BOUND, "{:?}", served.elapsed);
}

#[test]
fn a_body_that_outlasts_the_header_deadline_is_still_served() {
    let (served, (frames, _)) = serve(1, Duration::from_millis(500), 2, |mut stream| {
        open_connection(&mut stream, &[]);
        stream
            .write_all(&frame(HEADERS, END_HEADERS, 1, &request_block(true)))
            .unwrap();
        std::thread::sleep(Duration::from_millis(1_500));
        stream
            .write_all(&frame(DATA, END_STREAM, 1, b"late"))
            .unwrap();
        read_frames(&mut stream, Duration::from_secs(8))
    });
    assert_eq!(served.handled, 1);
    assert!(
        frames
            .iter()
            .any(|(kind, _, payload)| *kind == DATA && payload == b"xx"),
        "the response body did not arrive"
    );
}

#[test]
fn a_connection_closes_after_a_request_the_protocol_refuses() {
    let (served, _stream) = serve(1, BOUND, 2, |mut stream| {
        open_connection(&mut stream, &[]);
        // `accept-encoding` (static index 16) with a value that does not parse.
        let mut block = request_block(false);
        block.extend([0x0f, 0x01, 6]);
        block.extend(b"gzip;;");
        stream
            .write_all(&frame(HEADERS, END_STREAM | END_HEADERS, 1, &block))
            .unwrap();
        // The peer stays connected and keeps reading.
        let read = read_frames(&mut stream, Duration::from_secs(15));
        (stream, read)
    });
    assert_eq!(served.handled, 0);
    assert!(
        served.elapsed < Duration::from_secs(10),
        "the peer held the connection for {:?}",
        served.elapsed
    );
}

#[test]
fn a_trickled_body_is_cut_off_at_the_total_deadline() {
    let (served, _stream) = serve(1, BOUND, 2, |mut stream| {
        open_connection(&mut stream, &[]);
        stream
            .write_all(&frame(HEADERS, END_HEADERS, 1, &request_block(true)))
            .unwrap();
        // Every byte arrives well within the idle deadline.
        let started = Instant::now();
        while started.elapsed() < 3 * TRANSFER {
            if stream.write_all(&frame(DATA, 0, 1, b"x")).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        stream
    });
    assert_eq!(served.handled, 0);
    assert!(served.elapsed < 3 * TRANSFER, "{:?}", served.elapsed);
}

#[test]
fn a_trickled_http1_body_is_cut_off_at_the_total_deadline() {
    let _gc_guard = crate::collector::test_support::test_guard();
    crate::http_serve::within(2 * BOUND, move || {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let peer = std::thread::spawn(move || {
            let mut stream = TcpStream::connect(address).unwrap();
            stream
                .write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1000\r\n\r\n")
                .unwrap();
            let started = Instant::now();
            while started.elapsed() < 3 * TRANSFER && stream.write_all(b"x").is_ok() {
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        let elapsed = Arc::new(std::sync::Mutex::new(None));
        let report = Arc::clone(&elapsed);
        Executor::new().run_with_root(move || {
            let server = spawn(move || {
                let accepted = block_on_current(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    listener.accept().await.unwrap().0
                })
                .unwrap();
                let started = Instant::now();
                let _ = serve_once_with_timeouts(
                    HttpServerIo::from(accepted),
                    false,
                    DEFAULT_HTTP_SERVER_TIMEOUTS,
                    TRANSFER,
                    |_| panic!("an incomplete request must not reach the handler"),
                );
                *report.lock().unwrap() = Some(started.elapsed());
                0
            });
            await_task(server);
            0
        });
        peer.join().unwrap();
        let elapsed = elapsed.lock().unwrap().unwrap();
        assert!(elapsed < 3 * TRANSFER, "{elapsed:?}");
    })
}

unsafe extern "C" fn failing_producer(
    _context: *mut std::ffi::c_void,
    chunk_index: u64,
    out: *mut *mut std::ffi::c_void,
) -> i32 {
    if chunk_index > 0 {
        return 1;
    }
    unsafe { out.write(crate::array::alloc_byte_array(b"first")) };
    0
}

#[test]
fn a_producer_that_fails_while_the_peer_is_not_reading_does_not_block_its_owner() {
    let _gc_guard = crate::collector::test_support::test_guard();
    crate::http_serve::within(BOUND, || {
        Executor::new().run_with_root(|| {
            let server = spawn(|| {
                let capture = crate::string::alloc_owned("failing response producer");
                let context = crate::http_api::HttpServerProducerContext {
                    function: 0,
                    captures: capture as usize,
                    dispatch: 0,
                };
                let handle = unsafe {
                    crate::http_api::zirk_http_server_producer_register(
                        Some(failing_producer),
                        &context,
                        capture,
                    )
                };
                let producer = crate::http_api::take_http_server_producer(handle).unwrap();
                // Room for the first chunk only, and nobody takes it.
                let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
                let outcome =
                    pump_http_response_producer(producer, sender, Duration::from_millis(500));
                assert_eq!(outcome, Err(HttpRuntimeError::Transport));
                // The failure still reaches a peer that resumes reading.
                let failed = block_on_current(async move {
                    let first = receiver.recv().await;
                    let second = receiver.recv().await;
                    matches!(first, Some(Ok(_))) && matches!(second, Some(Err(_)))
                })
                .unwrap();
                assert!(failed, "the body would have ended as complete");
                1
            });
            assert_eq!(await_task(server), 1);
            0
        });
    });
}

/// Yields one chunk and then stays idle for `pause_ms` before ending the body.
unsafe fn one_then_idle(chunk_index: u64, out: *mut *mut std::ffi::c_void, pause_ms: i64) -> i32 {
    let bytes: &[u8] = if chunk_index == 0 {
        b"first"
    } else {
        crate::executor::sleep(pause_ms * 1_000_000);
        b""
    };
    unsafe { out.write(crate::array::alloc_byte_array(bytes)) };
    0
}

unsafe extern "C" fn endlessly_idle_producer(
    _context: *mut std::ffi::c_void,
    chunk_index: u64,
    out: *mut *mut std::ffi::c_void,
) -> i32 {
    unsafe { one_then_idle(chunk_index, out, 60_000) }
}

unsafe extern "C" fn briefly_idle_producer(
    _context: *mut std::ffi::c_void,
    chunk_index: u64,
    out: *mut *mut std::ffi::c_void,
) -> i32 {
    unsafe { one_then_idle(chunk_index, out, 2_500) }
}

fn registered(
    callback: crate::http_api::HttpUploadProducerCallback,
    heartbeat_ms: i32,
) -> crate::http_api::HttpServerBodyProducer {
    let capture = crate::string::alloc_owned("idle response producer");
    let context = crate::http_api::HttpServerProducerContext {
        function: 0,
        captures: capture as usize,
        dispatch: 0,
    };
    let handle = unsafe {
        crate::http_api::zirk_http_server_producer_register(Some(callback), &context, capture)
    };
    let mut producer = crate::http_api::take_http_server_producer(handle).unwrap();
    producer.set_sse_heartbeat_ms(heartbeat_ms).unwrap();
    producer
}

#[test]
fn an_idle_producer_whose_peer_does_not_read_is_released() {
    // With keep-alives, and with only the body itself left unread.
    for (capacity, heartbeat_ms) in [(2, 1_000), (1, 0)] {
        let _gc_guard = crate::collector::test_support::test_guard();
        crate::http_serve::within(BOUND, move || {
            let (sender, mut receiver) = tokio::sync::mpsc::channel(capacity);
            let seen = Arc::new(std::sync::Mutex::new(None));
            let report = Arc::clone(&seen);
            Executor::new().run_with_root(move || {
                let server = spawn(move || {
                    let producer = registered(endlessly_idle_producer, heartbeat_ms);
                    let outcome =
                        pump_http_response_producer(producer, sender, Duration::from_millis(500));
                    let cancelled = crate::executor::current_task_cancel_requested();
                    *report.lock().unwrap() = Some((outcome, cancelled));
                    0
                });
                while !crate::executor::task_is_terminal(server) {
                    crate::executor::sleep(1_000_000);
                }
                0
            });
            assert_eq!(
                seen.lock().unwrap().take(),
                Some((Err(HttpRuntimeError::Timeout), true))
            );
            // The body ends with an error once the peer makes room.
            let failed =
                std::iter::from_fn(|| receiver.blocking_recv()).any(|chunk| chunk.is_err());
            assert!(failed, "the body would have ended as complete");
        });
    }
}

#[test]
fn a_slow_reader_of_an_idle_event_stream_receives_it_whole() {
    let _gc_guard = crate::collector::test_support::test_guard();
    crate::http_serve::within(BOUND, || {
        Executor::new().run_with_root(|| {
            let server = spawn(|| {
                let producer = registered(briefly_idle_producer, 1_000);
                let (sender, mut receiver) =
                    tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(1);
                let reader = crate::network_future::spawn_on_reactor(async move {
                    let mut body = Vec::new();
                    loop {
                        tokio::time::sleep(Duration::from_millis(700)).await;
                        match receiver.recv().await {
                            Some(chunk) => body.extend(chunk.unwrap()),
                            None => return body,
                        }
                    }
                });
                let outcome = pump_http_response_producer(producer, sender, Duration::from_secs(2));
                assert_eq!(outcome, Ok(()));
                let body = block_on_current(reader).unwrap().unwrap();
                let body = String::from_utf8(body).unwrap();
                assert!(body.starts_with("first: keep-alive\n\n"), "{body:?}");
                1
            });
            assert_eq!(await_task(server), 1);
            0
        });
    });
}

#[test]
fn a_multiplexed_peer_that_sends_no_request_is_disconnected() {
    let (served, closed) = serve(2, Duration::from_secs(1), 2, |mut stream| {
        open_connection(&mut stream, &[]);
        read_frames(&mut stream, BOUND).1
    });
    assert!(closed);
    assert_eq!(served.outcome, Err(HttpRuntimeError::Timeout));
    assert_eq!(served.handled, 0);
    assert!(
        served.elapsed < Duration::from_secs(10),
        "{:?}",
        served.elapsed
    );
}

#[test]
fn a_multiplexed_peer_that_goes_silent_between_requests_is_disconnected() {
    let (served, closed) = serve(3, BOUND, 2, |mut stream| {
        open_connection(&mut stream, &[]);
        let request = frame(HEADERS, END_STREAM | END_HEADERS, 1, &request_block(false));
        stream.write_all(&request).unwrap();
        read_frames(&mut stream, BOUND).1
    });
    assert!(closed);
    assert_eq!(served.handled, 1);
    assert!(
        served.elapsed < Duration::from_secs(12),
        "{:?}",
        served.elapsed
    );
}

#[test]
fn a_slow_multiplexed_peer_is_served_every_request() {
    let (served, answered) = serve(2, Duration::from_secs(4), 2, |mut stream| {
        open_connection(&mut stream, &[]);
        let mut answered = 0;
        for id in [1, 3] {
            // Slow, and within the bounds: one byte group at a time.
            std::thread::sleep(Duration::from_secs(1));
            let request = frame(HEADERS, END_STREAM | END_HEADERS, id, &request_block(false));
            for part in request.chunks(7) {
                stream.write_all(part).unwrap();
                std::thread::sleep(Duration::from_millis(200));
            }
            let (frames, _) = read_frames(&mut stream, Duration::from_millis(500));
            answered += frames
                .iter()
                .filter(|(kind, stream, _)| *kind == DATA && *stream == id)
                .count()
                .min(1);
        }
        answered
    });
    assert_eq!(served.outcome, Ok(()));
    assert_eq!((served.handled, answered), (2, 2));
}

/// Keeps sending PING until the server closes the connection.
fn ping_until_closed(stream: &mut TcpStream) -> bool {
    let started = Instant::now();
    while started.elapsed() < BOUND {
        let sent = stream.write_all(&frame(PING, 0, 0, &[0; 8]));
        if sent.is_err() || read_frames(stream, Duration::from_secs(1)).1 {
            return true;
        }
    }
    false
}

#[test]
fn control_frames_do_not_keep_a_multiplexed_connection_open() {
    let (served, closed) = serve(3, BOUND, 2, |mut stream| {
        open_connection(&mut stream, &[]);
        let request = frame(HEADERS, END_STREAM | END_HEADERS, 1, &request_block(false));
        stream.write_all(&request).unwrap();
        ping_until_closed(&mut stream)
    });
    assert!(closed);
    assert_eq!(served.handled, 1);
    assert!(
        served.elapsed < Duration::from_secs(12),
        "{:?}",
        served.elapsed
    );
}

#[test]
fn a_multiplexed_response_that_is_never_taken_closes_the_connection() {
    // SETTINGS_INITIAL_WINDOW_SIZE of zero.
    let (served, closed) = serve(3, BOUND, 2, |mut stream| {
        open_connection(&mut stream, &[0, 4, 0, 0, 0, 0]);
        let request = frame(HEADERS, END_STREAM | END_HEADERS, 1, &request_block(false));
        stream.write_all(&request).unwrap();
        ping_until_closed(&mut stream)
    });
    assert!(closed);
    assert_eq!(served.outcome, Err(HttpRuntimeError::Timeout));
    assert!(
        served.elapsed < Duration::from_secs(10),
        "{:?}",
        served.elapsed
    );
}

#[test]
fn a_multiplexed_request_body_that_stops_halfway_is_given_up() {
    let (served, closed) = serve(3, BOUND, 2, |mut stream| {
        open_connection(&mut stream, &[]);
        let mut sent = frame(HEADERS, END_HEADERS, 1, &request_block(true));
        sent.extend(frame(DATA, 0, 1, b"half"));
        stream.write_all(&sent).unwrap();
        ping_until_closed(&mut stream)
    });
    assert!(closed);
    assert_eq!(served.handled, 0);
    assert!(
        served.elapsed < Duration::from_secs(16),
        "{:?}",
        served.elapsed
    );
}

/// A request whose answer is not encoded, so that it is as long on the wire.
fn unencoded_request(id: u32) -> Vec<u8> {
    let mut block = request_block(false);
    block.push(0);
    for text in ["accept-encoding", "identity"] {
        block.push(text.len() as u8);
        block.extend(text.bytes());
    }
    frame(HEADERS, END_STREAM | END_HEADERS, id, &block)
}

/// Reads stream `id`, granting more room every `pause` as data arrives, until
/// `expected` bytes have come or the server closes.
fn read_slowly(stream: &mut TcpStream, id: u32, expected: usize, pause: Duration) -> Vec<u8> {
    let started = Instant::now();
    let mut body = Vec::new();
    while body.len() < expected && started.elapsed() < BOUND {
        let (frames, closed) = read_frames(stream, pause);
        let mut taken = 0;
        for (kind, on, payload) in frames {
            if kind == DATA {
                taken += payload.len();
                if on == id {
                    body.extend(payload);
                }
            }
        }
        if closed {
            break;
        }
        if taken > 0 {
            let increment = (taken as u32).to_be_bytes();
            for target in [0, id] {
                let _ = stream.write_all(&frame(WINDOW_UPDATE, 0, target, &increment));
            }
        }
    }
    body
}

const LARGE_BODY: usize = 512 * 1024;

#[test]
fn a_large_body_read_slowly_but_steadily_is_delivered_whole() {
    let (served, (body, elapsed)) = serve(2, BOUND, LARGE_BODY, |mut stream| {
        open_connection(&mut stream, &[]);
        stream.write_all(&unencoded_request(1)).unwrap();
        let started = Instant::now();
        let body = read_slowly(&mut stream, 1, LARGE_BODY, Duration::from_millis(600));
        (body, started.elapsed())
    });
    assert_eq!(
        body.len(),
        LARGE_BODY,
        "after {elapsed:?}: {:?}",
        served.outcome
    );
    // The download takes longer than any one piece may.
    assert!(elapsed > TRANSFER, "{elapsed:?}");
}

#[test]
fn a_stream_that_is_never_taken_does_not_cut_off_the_others() {
    let (served, body) = serve(3, BOUND, LARGE_BODY, |mut stream| {
        // SETTINGS_INITIAL_WINDOW_SIZE of zero: stream 1 is given no room,
        // stream 3 is, a part at a time.
        open_connection(&mut stream, &[0, 4, 0, 0, 0, 0]);
        stream.write_all(&unencoded_request(1)).unwrap();
        stream.write_all(&unencoded_request(3)).unwrap();
        stream
            .write_all(&frame(WINDOW_UPDATE, 0, 3, &65_535u32.to_be_bytes()))
            .unwrap();
        read_slowly(&mut stream, 3, LARGE_BODY, Duration::from_millis(500))
    });
    assert_eq!(body.len(), LARGE_BODY, "{:?}", served.outcome);
    assert_eq!(served.outcome, Err(HttpRuntimeError::Timeout));
}

/// The first chunk of the body being produced, then a pause, then another.
unsafe fn produce_around_a_pause(
    chunk_index: u64,
    out: *mut *mut std::ffi::c_void,
    first: usize,
    pause_ms: i64,
    last: &[u8],
) -> i32 {
    let bytes = match chunk_index {
        0 => vec![b'x'; first],
        1 => {
            crate::executor::sleep(pause_ms * 1_000_000);
            last.to_vec()
        }
        _ => Vec::new(),
    };
    unsafe { out.write(crate::array::alloc_byte_array(&bytes)) };
    0
}

/// A chunk small enough to be one piece, a pause, and the end.
unsafe extern "C" fn short_then_ending_producer(
    _context: *mut std::ffi::c_void,
    chunk_index: u64,
    out: *mut *mut std::ffi::c_void,
) -> i32 {
    unsafe { produce_around_a_pause(chunk_index, out, 1_000, 500, b"") }
}

/// More than small socket buffers hold, a pause, and the end.
unsafe extern "C" fn large_then_ending_producer(
    _context: *mut std::ffi::c_void,
    chunk_index: u64,
    out: *mut *mut std::ffi::c_void,
) -> i32 {
    let bytes = match chunk_index {
        0..4 => vec![b'x'; 64 * 1024],
        4 => {
            crate::executor::sleep(500_000_000);
            Vec::new()
        }
        _ => Vec::new(),
    };
    unsafe { out.write(crate::array::alloc_byte_array(&bytes)) };
    0
}

unsafe extern "C" fn producer_slower_than_the_limit(
    _context: *mut std::ffi::c_void,
    chunk_index: u64,
    out: *mut *mut std::ffi::c_void,
) -> i32 {
    unsafe { produce_around_a_pause(chunk_index, out, 5, 4_000, b"last") }
}

fn streamed(callback: crate::http_api::HttpUploadProducerCallback) -> HttpResponseValues {
    let mut response = simple_response(200, b"");
    response.body_producer = Some(registered(callback, 0));
    response
}

#[test]
fn a_streamed_response_without_room_to_be_sent_closes_the_connection() {
    let (served, closed) = serve_handling(
        3,
        BOUND,
        None,
        |_| streamed(short_then_ending_producer),
        |mut stream| {
            open_connection(&mut stream, &[0, 4, 0, 0, 0, 0]);
            stream.write_all(&unencoded_request(1)).unwrap();
            ping_until_closed(&mut stream)
        },
    );
    assert!(closed);
    assert_eq!(served.outcome, Err(HttpRuntimeError::Timeout));
    assert!(
        served.elapsed < Duration::from_secs(10),
        "{:?}",
        served.elapsed
    );
}

#[test]
fn a_streamed_response_that_ends_while_the_socket_is_not_read_closes_the_connection() {
    let (served, _unread) = serve_handling(
        3,
        BOUND,
        Some(4 * 1024),
        |_| streamed(large_then_ending_producer),
        |mut stream| {
            // All the room HTTP/2 allows, and then nothing is read.
            let most = 0x7fff_ffffu32;
            let mut settings = vec![0, 4];
            settings.extend(most.to_be_bytes());
            open_connection(&mut stream, &settings);
            stream
                .write_all(&frame(WINDOW_UPDATE, 0, 0, &(most - 65_535).to_be_bytes()))
                .unwrap();
            stream.write_all(&unencoded_request(1)).unwrap();
            // Kept open and unread until the server has returned.
            stream
        },
    );
    assert_eq!(served.outcome, Err(HttpRuntimeError::Timeout));
    assert!(
        served.elapsed < Duration::from_secs(10),
        "{:?}",
        served.elapsed
    );
}

#[test]
fn a_handler_and_a_producer_slower_than_the_limit_are_waited_for() {
    let (served, body) = serve_handling(
        2,
        BOUND,
        None,
        |_| {
            crate::executor::sleep(4_000_000_000);
            streamed(producer_slower_than_the_limit)
        },
        |mut stream| {
            open_connection(&mut stream, &[]);
            stream.write_all(&unencoded_request(1)).unwrap();
            read_slowly(&mut stream, 1, 9, Duration::from_millis(200))
        },
    );
    assert_eq!(body, b"xxxxxlast", "{:?}", served.outcome);
}
