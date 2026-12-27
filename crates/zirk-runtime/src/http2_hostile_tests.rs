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
    let _gc_guard = crate::collector::test_support::test_guard();
    crate::http_serve::within(2 * BOUND, move || {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let peer = std::thread::spawn(move || {
            let stream = TcpStream::connect(address).unwrap();
            stream.set_write_timeout(Some(BOUND)).unwrap();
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
                let handler = move |_| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    simple_response(200, &vec![b'x'; body_bytes])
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
                    serve_http2_many_offloaded(io, false, max_requests, Default::default(), handler)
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
