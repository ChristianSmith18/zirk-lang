//! Several HTTP/1.1 requests over one connection, against real loopback peers.

use super::kept::serve_kept_http1;
use super::*;
use crate::executor::{Executor, await_task, spawn};
use crate::http_limits::ServerLimits;
use crate::http_reuse::{Budget, KeptConnection, MAX_REQUESTS, Phase, Reuse};
use crate::http_serve::{Limits, Listener, serve_listener, within};
use crate::network_future::block_on_current;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Mutex;
use std::time::Instant;

const BOUND: Duration = Duration::from_secs(20);

/// The path and body of each request the handler received.
type Seen = Vec<(String, Vec<u8>)>;

/// Serves the one connection `peer` opens and returns what the peer saw, what
/// the handler received and how many requests were taken from the budget.
fn serve<T: Send + 'static>(
    header_timeout: Duration,
    transfer_timeout: Duration,
    answer: usize,
    peer: impl FnOnce(TcpStream) -> T + Send + 'static,
) -> (T, Seen, u64) {
    let limits = ServerLimits::default();
    serve_with(limits, header_timeout, transfer_timeout, answer, peer)
}

fn serve_with<T: Send + 'static>(
    limits: ServerLimits,
    header_timeout: Duration,
    transfer_timeout: Duration,
    answer: usize,
    peer: impl FnOnce(TcpStream) -> T + Send + 'static,
) -> (T, Seen, u64) {
    let _gc_guard = crate::collector::test_support::test_guard();
    within(2 * BOUND, move || {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let peer = std::thread::spawn(move || peer(connect(address)));
        let seen = Arc::new(Mutex::new(Seen::new()));
        let calls = Arc::clone(&seen);
        let budget = Budget::new(u64::MAX);
        let used = Arc::clone(&budget);
        Executor::new().run_with_root(move || {
            let server = spawn(move || {
                let accepted = block_on_current(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    listener.accept().await.unwrap().0
                })
                .unwrap();
                let (_phase, updates) = tokio::sync::watch::channel(Phase::Open);
                assert!(budget.take());
                serve_kept_http1(
                    HttpServerIo::from(accepted),
                    false,
                    header_timeout,
                    transfer_timeout,
                    limits,
                    Reuse {
                        here: None,
                        budget,
                        phase: updates,
                        streams: Arc::new(tokio::sync::Semaphore::new(256)),
                        bodies: crate::http_body_memory::BodyMemory::new(&ServerLimits::default()),
                    },
                    move |request: HttpRequestValues| {
                        calls
                            .lock()
                            .unwrap()
                            .push((request.url.path().to_owned(), request.body));
                        simple_response(200, &vec![b'x'; answer])
                    },
                );
                0
            });
            await_task(server);
            0
        });
        let answers = peer.join().unwrap();
        let seen = std::mem::take(&mut *seen.lock().unwrap());
        (answers, seen, used.used())
    })
}

fn connect(address: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(Some(BOUND)).unwrap();
    stream.set_write_timeout(Some(BOUND)).unwrap();
    stream
}

/// Reads one response with a declared length: its header block and its body.
/// `None` once the server has closed the connection.
fn read_one(stream: &mut TcpStream) -> Option<(String, usize)> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) => head.push(byte[0]),
            _ => return None,
        }
    }
    let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .map_or(0, |value| value.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).ok()?;
    Some((head, length))
}

fn read_until_closed(stream: &mut TcpStream) -> Vec<String> {
    std::iter::from_fn(|| read_one(stream))
        .map(|(head, _)| head)
        .collect()
}

/// Sends all of `bytes` at once and returns the answers until the server closes
/// the connection, and what the handler received.
fn send(bytes: impl Into<Vec<u8>>) -> (Vec<String>, Seen) {
    let bytes = bytes.into();
    let (answers, seen, _) = serve(Duration::from_millis(500), BOUND, 2, move |mut stream| {
        let _ = stream.write_all(&bytes);
        read_until_closed(&mut stream)
    });
    (answers, seen)
}

fn paths(seen: &Seen) -> Vec<&str> {
    seen.iter().map(|(path, _)| path.as_str()).collect()
}

fn closes(head: &str) -> bool {
    head.contains("connection: close")
}

const GET: &str = "GET /next HTTP/1.1\r\nHost: x\r\nAccept-Encoding: identity\r\n\r\n";

#[test]
fn a_connection_carries_several_requests() {
    let (answers, seen, used) = serve(BOUND, BOUND, 2, |mut stream| {
        (0..3)
            .map(|index| {
                let request = format!("GET /{index} HTTP/1.1\r\nHost: x\r\n\r\n");
                stream.write_all(request.as_bytes()).unwrap();
                read_one(&mut stream).unwrap().0
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(paths(&seen), ["/0", "/1", "/2"]);
    assert!(!answers.iter().any(|head| closes(head)), "{answers:?}");
    // The request promised to the connection and never sent was returned.
    assert_eq!(used, 3);
}

/// What a handler leaves open ends with its request, although the next request
/// of the connection is answered by the same task.
#[test]
fn requests_that_follow_closely_share_a_task_and_nothing_else() {
    let _gc_guard = crate::collector::test_support::test_guard();
    within(2 * BOUND, || {
        let (stream, accepted) = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let stream = connect(listener.local_addr().unwrap());
            let accepted = listener.accept().unwrap().0;
            accepted.set_nonblocking(true).unwrap();
            (stream, accepted)
        };
        let peer = std::thread::spawn(move || {
            let mut stream = stream;
            for pause in [0, 0, 1_500] {
                std::thread::sleep(Duration::from_millis(pause));
                stream.write_all(GET.as_bytes()).unwrap();
                assert!(read_one(&mut stream).unwrap().0.contains(" 200 "));
            }
        });
        let tasks = Arc::new(Mutex::new(Vec::new()));
        let calls = Arc::clone(&tasks);
        Executor::new().run_with_root(move || {
            let server = spawn(move || {
                let accepted =
                    block_on_current(
                        async move { tokio::net::TcpStream::from_std(accepted).unwrap() },
                    )
                    .unwrap();
                let budget = Budget::new(u64::MAX);
                let (_phase, updates) = tokio::sync::watch::channel(Phase::Open);
                assert!(budget.take());
                serve_kept_http1(
                    HttpServerIo::from(accepted),
                    false,
                    BOUND,
                    BOUND,
                    ServerLimits::default(),
                    Reuse {
                        here: None,
                        budget,
                        phase: updates,
                        streams: Arc::new(tokio::sync::Semaphore::new(256)),
                        bodies: crate::http_body_memory::BodyMemory::new(&ServerLimits::default()),
                    },
                    move |_: HttpRequestValues| {
                        let task = crate::executor::current_task();
                        let left = crate::network_cause::recorded(task);
                        crate::network_cause::record_for_test();
                        calls.lock().unwrap().push((task, left));
                        simple_response(200, b"")
                    },
                );
                0
            });
            await_task(server);
            0
        });
        peer.join().unwrap();
        let tasks = tasks.lock().unwrap();
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].0, tasks[1].0);
        assert_ne!(tasks[1].0, tasks[2].0, "the pause ended the first task");
        assert!(tasks.iter().all(|(_, left)| !left), "{tasks:?}");
    });
}

#[test]
fn a_question_about_the_whole_server_leaves_the_next_request_its_host() {
    let host = || hyper::http::uri::Authority::from_static("example.com");
    let server = LastServer::default();
    for target in ["*", ":81/", "@other.test/", "", "?a"] {
        assert!(server.url(false, host(), target).is_err(), "{target}");
        let next = server.url(false, host(), "/next?a=1").unwrap();
        assert_eq!(next.as_str(), "http://example.com/next?a=1");
    }
    let other = hyper::http::uri::Authority::from_static("other.test");
    let next = server.url(false, other, "/").unwrap();
    assert_eq!(next.as_str(), "http://other.test/");

    let (answers, seen) = send(format!("OPTIONS * HTTP/1.1\r\nHost: x\r\n\r\n{GET}"));
    assert_eq!(answers.len(), 2);
    assert_eq!(paths(&seen), ["/", "/next"]);

    let (answers, seen) = send("GET * HTTP/1.1\r\nHost: x\r\n\r\n");
    assert!(answers[0].starts_with("http/1.1 400"), "{answers:?}");
    assert!(seen.is_empty(), "{seen:?}");
}

#[test]
fn a_peer_that_asks_to_close_is_obeyed() {
    let (answers, seen) = send(format!(
        "GET /last HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n{GET}"
    ));
    assert_eq!(answers.len(), 1);
    assert_eq!(paths(&seen), ["/last"]);

    let (answers, seen) = send(format!("GET /old HTTP/1.0\r\nHost: x\r\n\r\n{GET}"));
    assert_eq!(answers.len(), 1);
    assert_eq!(paths(&seen), ["/old"]);
}

#[test]
fn requests_sent_together_are_told_apart_by_their_length() {
    let (answers, seen) = send(format!(
        "POST /a HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{GET}\r\n{GET}",
        GET.len()
    ));
    assert_eq!(answers.len(), 2);
    assert_eq!(paths(&seen), ["/a", "/next"]);
    assert_eq!(seen[0].1, GET.as_bytes());
}

#[test]
fn an_ambiguous_later_request_closes_the_connection() {
    for fields in [
        "Content-Length: 3\r\nTransfer-Encoding: chunked",
        "Content-Length: 3\r\nContent-Length: 4",
        "Content-Length: 3, 3",
        "Content-Length: +3",
        "no colon",
    ] {
        let (answers, seen) = send(format!(
            "{GET}POST /bad HTTP/1.1\r\nHost: x\r\n{fields}\r\n\r\nabc{GET}"
        ));
        assert_eq!(paths(&seen), ["/next"], "{fields}");
        // The parser refuses what the framing check leaves to it.
        assert!(answers.len() <= 2, "{fields}: {answers:?}");
        assert!(answers.iter().skip(1).all(|head| head.contains(" 400 ")));
    }
}

#[test]
fn nothing_is_read_after_a_request_whose_end_is_not_certain() {
    let chunked = "POST /chunked HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n\
                   3\r\nabc\r\n0\r\n\r\n";
    let (answers, seen) = send(format!("{chunked}{GET}"));
    assert_eq!(paths(&seen), ["/chunked"]);
    assert_eq!(seen[0].1, b"abc");
    assert_eq!(answers.len(), 1);
    assert!(closes(&answers[0]));

    for request in [
        // The parser may take a bare LF for the end of a line.
        "GET /a HTTP/1.1\nHost: x\n\nGET /b HTTP/1.1\r\nHost: x\r\n\r\n",
        "GET /a HTTP/1.1\r\nHost: x\n\r\nGET /b HTTP/1.1\r\nHost: x\r\n\r\n",
        "GET /a HTTP/1.1\r\nHost: x\r\nUpgrade: other\r\nConnection: upgrade\r\n\r\n",
        "GET /a HTTP/1.1\r\nHost: x\r\nContent-Length : 3\r\n\r\nabc",
    ] {
        let (answers, seen) = send(format!("{request}{GET}"));
        assert!(seen.len() <= 1, "{request:?}: {seen:?}");
        assert!(answers.len() <= 1, "{request:?}: {answers:?}");
        assert!(answers.iter().all(|head| closes(head)), "{answers:?}");
    }
}

#[test]
fn a_refused_request_ends_the_connection() {
    let refusals = [
        (
            "431",
            format!(
                "GET /big HTTP/1.1\r\nHost: x\r\nA: {}\r\n\r\n",
                "a".repeat(70_000)
            ),
        ),
        (
            "413",
            format!(
                "POST /big HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: {}\r\n\r\n",
                64 << 20
            ),
        ),
        (
            "400",
            "GET /two HTTP/1.1\r\nHost: x\r\nHost: y\r\n\r\n".to_owned(),
        ),
    ];
    for (status, request) in refusals {
        let (answers, seen) = send(format!("{GET}{request}{GET}"));
        assert_eq!(paths(&seen), ["/next"], "{status}");
        assert_eq!(answers.len(), 2, "{status}: {answers:?}");
        assert!(answers[1].contains(status), "{answers:?}");
        assert!(closes(&answers[1]));
    }
}

/// A peer that sends its whole body before it reads gets the answer, and a load
/// balancer does not take the end of the connection for a failure.
#[test]
fn a_refused_body_of_any_size_receives_its_answer() {
    let limits = ServerLimits {
        body_bytes: 1000,
        ..ServerLimits::default()
    };
    for chunked in [false, true] {
        let (answer, seen, _) = serve_with(limits, BOUND, BOUND, 2, move |mut stream| {
            let (size, piece) = (60 << 20, vec![b'x'; 1 << 20]);
            let framing = if chunked {
                "Transfer-Encoding: chunked".to_owned()
            } else {
                format!("Content-Length: {size}")
            };
            let head = format!("POST / HTTP/1.1\r\nHost: x\r\n{framing}\r\n\r\n");
            stream.write_all(head.as_bytes()).unwrap();
            for _ in 0..size / piece.len() {
                if chunked {
                    stream.write_all(b"100000\r\n").unwrap();
                }
                stream.write_all(&piece).unwrap();
                if chunked {
                    stream.write_all(b"\r\n").unwrap();
                }
            }
            read_one(&mut stream).unwrap()
        });
        assert!(answer.0.contains("413"), "{answer:?}");
        assert!(seen.is_empty());
    }
}

/// A load balancer keeps its connections for longer than a peer may take to send
/// the headers of a request.
#[test]
fn an_idle_connection_has_a_time_of_its_own() {
    let (headers, idle) = (Duration::from_millis(300), Duration::from_millis(1500));
    let limits = ServerLimits {
        idle: Some(idle),
        ..ServerLimits::default()
    };
    let (cut, seen, _) = serve_with(limits, headers, BOUND, 2, move |mut stream| {
        for _ in 0..2 {
            stream.write_all(GET.as_bytes()).unwrap();
            read_one(&mut stream).unwrap();
            std::thread::sleep(3 * headers);
        }
        // Part of a request: now the time of the headers counts.
        stream.write_all(&GET.as_bytes()[..5]).unwrap();
        let started = Instant::now();
        assert!(read_one(&mut stream).is_none());
        started.elapsed()
    });
    assert_eq!(seen.len(), 2);
    assert!(cut >= headers / 2 && cut < idle, "{cut:?}");

    let (waited, seen, _) = serve_with(limits, headers, BOUND, 2, move |mut stream| {
        stream.write_all(GET.as_bytes()).unwrap();
        read_one(&mut stream).unwrap();
        let started = Instant::now();
        assert!(read_one(&mut stream).is_none());
        started.elapsed()
    });
    assert_eq!(seen.len(), 1);
    assert!(waited >= idle * 9 / 10 && waited < 10 * idle, "{waited:?}");

    // Before its first request there is only the time of the headers.
    let (waited, _, _) = serve_with(limits, headers, BOUND, 2, move |mut stream| {
        let started = Instant::now();
        assert!(read_one(&mut stream).is_none());
        started.elapsed()
    });
    assert!(waited < idle, "{waited:?}");
}

#[test]
fn an_idle_or_trickling_peer_is_disconnected() {
    let limit = Duration::from_millis(400);
    let (waited, seen, _) = serve(limit, BOUND, 2, move |mut stream| {
        stream.write_all(GET.as_bytes()).unwrap();
        read_one(&mut stream).unwrap();
        let started = Instant::now();
        assert!(read_one(&mut stream).is_none());
        started.elapsed()
    });
    assert_eq!(seen.len(), 1);
    assert!(waited >= limit / 2 && waited < 10 * limit, "{waited:?}");

    let (waited, seen, _) = serve(limit, BOUND, 2, move |mut stream| {
        stream.write_all(GET.as_bytes()).unwrap();
        read_one(&mut stream).unwrap();
        let started = Instant::now();
        // Every byte is progress, but the header block has one deadline.
        for byte in GET.bytes().cycle().filter(|byte| *byte != b'\r') {
            if stream.write_all(&[byte]).is_err() || started.elapsed() > 10 * limit {
                break;
            }
            std::thread::sleep(limit / 8);
        }
        started.elapsed()
    });
    assert_eq!(seen.len(), 1);
    assert!(waited < 10 * limit, "{waited:?}");
}

#[test]
fn a_slow_download_is_not_cut_by_the_header_limit() {
    let size = 12 << 20;
    let (received, seen, _) = serve(Duration::from_millis(200), BOUND, size, |mut stream| {
        stream.write_all(GET.as_bytes()).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        let first = read_one(&mut stream).map(|(_, length)| length);
        stream.write_all(GET.as_bytes()).unwrap();
        (first, read_one(&mut stream).map(|(_, length)| length))
    });
    // Windows takes the whole response at once, so there the peer has been idle
    // since then and its second request comes too late.
    let second = (!cfg!(windows)).then_some(size);
    assert_eq!(received, (Some(size), second));
    assert_eq!(seen.len(), if cfg!(windows) { 1 } else { 2 });
}

// Windows takes the whole response at once, so there is nothing left to wait for.
#[cfg(not(windows))]
#[test]
fn a_response_left_untaken_ends_the_connection() {
    let (mut stream, _, _) = serve(BOUND, Duration::from_millis(500), 12 << 20, |mut stream| {
        stream.write_all(GET.as_bytes()).unwrap();
        // Kept open and unread until the server has returned.
        stream
    });
    assert_eq!(read_one(&mut stream), None);
}

/// Whether a connection with a transfer limit of 300 ms is still kept after a
/// second of responses whose `size` bytes the peer takes 50 ms to accept.
fn outlasts_a_second_of_pieces(size: usize) -> bool {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (_phase, phase) = tokio::sync::watch::channel(Phase::Open);
        let reuse = Reuse {
            here: None,
            budget: Budget::new(u64::MAX),
            phase,
            streams: Arc::new(tokio::sync::Semaphore::new(256)),
            bodies: crate::http_body_memory::BodyMemory::new(&ServerLimits::default()),
        };
        let connection = KeptConnection::new(reuse, BOUND, BOUND, Duration::from_millis(300));
        let pieces = async {
            for _ in 0..20 {
                connection.writing();
                tokio::time::sleep(Duration::from_millis(50)).await;
                connection.wrote(size);
                connection.flushed();
            }
        };
        tokio::select! {
            () = connection.overdue() => false,
            () = pieces => true,
        }
    })
}

#[test]
fn a_peer_that_takes_a_response_little_by_little_is_disconnected() {
    assert!(!outlasts_a_second_of_pieces(64));
    assert!(outlasts_a_second_of_pieces(8 * 1024));
}

#[test]
fn a_connection_ends_after_its_last_request() {
    let (answers, seen, _) = serve(BOUND, BOUND, 2, |mut stream| {
        let mut closed = Vec::new();
        for index in 1..=MAX_REQUESTS {
            stream.write_all(GET.as_bytes()).unwrap();
            if closes(&read_one(&mut stream).unwrap().0) {
                closed.push(index);
            }
        }
        assert!(read_one(&mut stream).is_none());
        closed
    });
    assert_eq!(answers, [MAX_REQUESTS]);
    assert_eq!(seen.len() as u64, MAX_REQUESTS);
}

/// A small deterministic generator, so a failure can be repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }
}

#[test]
fn requests_survive_any_split_and_mutations_add_none() {
    for seed in 1..=60_u64 {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut wire = Vec::new();
        let mut expected = Seen::new();
        for index in 0..1 + random.below(6) {
            // Bodies look like requests, so a wrong boundary is noticed.
            let body = GET.repeat(random.below(400)).into_bytes();
            wire.extend_from_slice(
                format!(
                    "POST /{index} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .as_bytes(),
            );
            wire.extend_from_slice(&body);
            expected.push((format!("/{index}"), body));
        }
        // Every third run damages one byte before the first length. The first
        // request may then be refused, but its body may not turn into one.
        let damaged = seed % 3 == 0;
        if damaged {
            let head = wire
                .windows(8)
                .position(|name| name == b"Content-")
                .unwrap();
            let position = random.below(head);
            wire[position] = random.below(256) as u8;
        }
        let (_, seen, _) = serve(Duration::from_millis(300), BOUND, 2, move |mut stream| {
            let mut reader = stream.try_clone().unwrap();
            let answers = std::thread::spawn(move || read_until_closed(&mut reader).len());
            let mut rest = wire.as_slice();
            while !rest.is_empty() {
                let count = (1 + random.below(3_000)).min(rest.len());
                if stream.write_all(&rest[..count]).is_err() {
                    break;
                }
                rest = &rest[count..];
            }
            answers.join().unwrap()
        });
        if damaged {
            assert!(seen.len() <= expected.len(), "seed {seed}");
            assert!(
                !paths(&seen).contains(&"/next"),
                "seed {seed}: {:?}",
                paths(&seen)
            );
        } else {
            assert_eq!(seen, expected, "seed {seed}");
        }
    }
}

/// Runs `peer` against a listener with the given bounds, and returns the count
/// the serving call reported.
fn listen<T: Send + 'static>(
    max_accepted: u64,
    max_connections: usize,
    peer: impl FnOnce(SocketAddr, tokio::sync::watch::Sender<bool>) -> T + Send + 'static,
) -> (T, Result<u64, HttpRuntimeError>) {
    let ok = |_| simple_response(200, b"ok");
    listen_answering(max_accepted, max_connections, ok, peer)
}

/// As [`listen`], with the function that answers.
fn listen_answering<T: Send + 'static>(
    max_accepted: u64,
    max_connections: usize,
    handler: impl Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + Sync + 'static,
    peer: impl FnOnce(SocketAddr, tokio::sync::watch::Sender<bool>) -> T + Send + 'static,
) -> (T, Result<u64, HttpRuntimeError>) {
    let _gc_guard = crate::collector::test_support::test_guard();
    within(2 * BOUND, move || {
        let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = reserved.local_addr().unwrap();
        drop(reserved);
        let result = Arc::new(Mutex::new(None));
        let report = Arc::clone(&result);
        let (address_tx, address_rx) = std::sync::mpsc::channel();
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let peer = std::thread::spawn(move || peer(address_rx.recv().unwrap(), stop));
        Executor::new().run_with_root(move || {
            let server = spawn(move || {
                let grant =
                    zirk_runtime_core::network_policy::EffectiveNetworkGrant::from_verified_scopes(
                        [],
                        [address.to_string()],
                    )
                    .unwrap();
                let listener =
                    crate::network_transport::TcpListener::bind(address, &grant).unwrap();
                address_tx.send(address).unwrap();
                let limits = Limits {
                    max_accepted,
                    reuse: true,
                    max_connections,
                    max_handlers: 4,
                    counts_elsewhere: true,
                    shared: false,
                    header_timeout: BOUND,
                    drain_timeout: BOUND,
                    server: ServerLimits::default(),
                };
                *report.lock().unwrap() = Some(serve_listener(
                    &Listener::Tcp(listener),
                    &limits,
                    stopped,
                    handler,
                ));
                0
            });
            await_task(server);
            0
        });
        let seen = peer.join().unwrap();
        (seen, result.lock().unwrap().take().unwrap())
    })
}

#[test]
fn a_bounded_call_counts_requests_and_not_connections() {
    let (answers, served) = listen(3, 4, |address, _stop| {
        let mut stream = connect(address);
        let ask = |stream: &mut TcpStream| {
            stream.write_all(GET.as_bytes()).unwrap();
            closes(&read_one(stream).unwrap().0)
        };
        // The last request of the call is kept for a new connection.
        let first = [ask(&mut stream), ask(&mut stream)];
        assert!(read_one(&mut stream).is_none());
        (first, ask(&mut connect(address)))
    });
    assert_eq!(answers, ([false, true], true));
    assert_eq!(served, Ok(3));
}

#[test]
fn a_promised_request_that_never_comes_serves_another_peer() {
    // Counted from here, because a test waits for its turn before it listens.
    let (started, served) = listen(2, 4, |address, _stop| {
        let started = Instant::now();
        let mut idle = connect(address);
        idle.write_all(GET.as_bytes()).unwrap();
        read_one(&mut idle).unwrap();
        let mut other = connect(address);
        other.write_all(GET.as_bytes()).unwrap();
        read_one(&mut other).unwrap();
        drop(idle);
        started
    });
    assert_eq!(served, Ok(2));
    assert!(started.elapsed() < BOUND / 2);
}

#[test]
fn an_idle_connection_gives_its_place_to_a_waiting_peer() {
    let ((waited, idle), served) = listen(u64::MAX, 1, |address, stop| {
        let mut idle = connect(address);
        idle.write_all(GET.as_bytes()).unwrap();
        read_one(&mut idle).unwrap();
        let started = Instant::now();
        let mut other = connect(address);
        other.write_all(GET.as_bytes()).unwrap();
        read_one(&mut other).unwrap();
        let waited = started.elapsed();
        stop.send(true).unwrap();
        (waited, read_one(&mut idle))
    });
    assert!(waited < BOUND / 4, "{waited:?}");
    assert_eq!(idle, None);
    assert_eq!(served, Ok(2));
}

/// A client that leaves does not make room for another while what it asked for
/// goes on, or a few clients could pile up any amount of work.
#[test]
fn a_connection_keeps_its_place_until_its_handler_ends() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let most = Arc::new(AtomicUsize::new(0));
    let (running, seen) = (Arc::new(AtomicUsize::new(0)), Arc::clone(&most));
    let handler = move |_: HttpRequestValues| {
        seen.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        // It never looks at its cancellation.
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(300) {
            crate::executor::yield_now();
        }
        running.fetch_sub(1, Ordering::SeqCst);
        simple_response(200, b"ok")
    };
    let ((), served) = listen_answering(4, 1, handler, |address, _stop| {
        for _ in 0..3 {
            let mut leaving = connect(address);
            leaving.write_all(GET.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut last = connect(address);
        last.write_all(GET.as_bytes()).unwrap();
        read_one(&mut last).unwrap();
    });
    assert_eq!(served, Ok(4));
    assert_eq!(most.load(Ordering::SeqCst), 1);
}

#[test]
fn a_shutdown_closes_idle_connections_at_once() {
    let (waited, served) = listen(u64::MAX, 8, |address, stop| {
        let mut idle: Vec<_> = (0..3).map(|_| connect(address)).collect();
        for stream in &mut idle {
            stream.write_all(GET.as_bytes()).unwrap();
            read_one(stream).unwrap();
        }
        let started = Instant::now();
        stop.send(true).unwrap();
        for stream in &mut idle {
            assert!(read_one(stream).is_none());
        }
        started.elapsed()
    });
    assert!(waited < BOUND / 4, "{waited:?}");
    assert_eq!(served, Ok(3));
}
