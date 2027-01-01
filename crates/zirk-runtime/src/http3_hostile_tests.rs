//! HTTP/3 connections against peers that do not follow the protocol's intent.
//! Every peer is a loopback QUIC client on its own thread.

use super::*;
use crate::executor::{Executor, await_task, spawn};
use crate::http_limits::ServerLimits;
use crate::network_future::{block_on_current, spawn_on_reactor};
use quinn::crypto::rustls::QuicClientConfig;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// No single scenario may take longer than this.
const BOUND: Duration = Duration::from_secs(20);
/// The total body and response deadline the server under test runs with.
const TRANSFER: Duration = Duration::from_secs(3);
/// Request streams one connection may use.
const PER_CONNECTION: usize = 8;

type Requests = h3::client::SendRequest<h3_quinn::OpenStreams, Bytes>;

fn request(headers: &[(&str, String)]) -> http::Request<()> {
    let mut builder = http::Request::builder()
        .method("POST")
        .uri("https://127.0.0.1/");
    for (name, value) in headers {
        builder = builder.header(*name, value);
    }
    builder.body(()).unwrap()
}

/// Connects, granting each stream `window` bytes of credit if one is given.
async fn connect(address: std::net::SocketAddr, window: Option<u32>) -> (Endpoint, Requests) {
    let tls = prepare_http3_tls(Some(
        crate::network_transport::client_tls_config_with_trust_roots(
            vec![include_bytes!("../testdata/tls-loopback-root.der").to_vec()],
            false,
        )
        .unwrap(),
    ))
    .unwrap();
    let crypto = QuicClientConfig::try_from((*tls).clone()).unwrap();
    let mut endpoint = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    let mut config = ClientConfig::new(Arc::new(crypto));
    if let Some(window) = window {
        let mut transport = TransportConfig::default();
        transport.stream_receive_window(VarInt::from_u32(window));
        config.transport_config(Arc::new(transport));
    }
    endpoint.set_default_client_config(config);
    let connection = endpoint
        .connect(address, "127.0.0.1")
        .unwrap()
        .await
        .unwrap();
    let (mut driver, requests) = h3::client::new(h3_quinn::Connection::new(connection))
        .await
        .unwrap();
    tokio::spawn(async move { std::future::poll_fn(|cx| driver.poll_close(cx)).await });
    (endpoint, requests)
}

/// Serves one connection from `peer` and returns how many handlers ran, how
/// long the connection was served and what the peer saw.
fn serve<T, F>(
    body_bytes: usize,
    peer: impl FnOnce(Requests) -> F + Send + 'static,
) -> (usize, Duration, T)
where
    T: Send + 'static,
    F: std::future::Future<Output = T>,
{
    serve_with(body_bytes, 0, None, peer)
}

/// [`serve`] with a response header of `header_bytes` bytes and a peer that
/// grants each stream only `window` bytes.
fn serve_with<T, F>(
    body_bytes: usize,
    header_bytes: usize,
    window: Option<u32>,
    peer: impl FnOnce(Requests) -> F + Send + 'static,
) -> (usize, Duration, T)
where
    T: Send + 'static,
    F: std::future::Future<Output = T>,
{
    let handler = move |_: http::Request<Vec<u8>>| {
        let mut response = http::Response::new(Http3ResponseBody::Buffered(vec![b'x'; body_bytes]));
        if header_bytes > 0 {
            response.headers_mut().insert(
                "x-large",
                http::HeaderValue::from_bytes(&vec![b'v'; header_bytes]).unwrap(),
            );
        }
        response
    };
    serve_handler(ServerLimits::default(), window, handler, peer)
}

/// [`serve`] with limits and a handler of the caller's.
fn serve_handler<T, F>(
    limits: ServerLimits,
    window: Option<u32>,
    handler: impl Fn(http::Request<Vec<u8>>) -> http::Response<Http3ResponseBody>
    + Clone
    + Send
    + 'static,
    peer: impl FnOnce(Requests) -> F + Send + 'static,
) -> (usize, Duration, T)
where
    T: Send + 'static,
    F: std::future::Future<Output = T>,
{
    serve_handlers(4, limits, window, handler, peer)
}

/// [`serve_handler`] with room for `handlers` requests at once.
fn serve_handlers<T, F>(
    handlers: usize,
    limits: ServerLimits,
    window: Option<u32>,
    handler: impl Fn(http::Request<Vec<u8>>) -> http::Response<Http3ResponseBody>
    + Clone
    + Send
    + 'static,
    peer: impl FnOnce(Requests) -> F + Send + 'static,
) -> (usize, Duration, T)
where
    T: Send + 'static,
    F: std::future::Future<Output = T>,
{
    let _gc_guard = crate::collector::test_support::test_guard();
    crate::http_serve::within(2 * BOUND, move || {
        let config = crate::network_transport::TlsServerConfig::from_der(
            vec![include_bytes!("../testdata/tls-loopback-cert.der").to_vec()],
            include_bytes!("../testdata/tls-loopback-key.der").to_vec(),
            false,
        )
        .unwrap()
        .into_http3_quic_config()
        .unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (address_tx, address_rx) = std::sync::mpsc::channel::<std::net::SocketAddr>();
        let client = std::thread::spawn(move || {
            let address = address_rx.recv().unwrap();
            runtime.block_on(async move {
                let (endpoint, requests) = connect(address, window).await;
                let seen = tokio::time::timeout(BOUND, peer(requests)).await.unwrap();
                endpoint.close(VarInt::from_u32(0), b"done");
                // Lets the close reach the server before this runtime stops.
                let _ = tokio::time::timeout(BOUND, endpoint.wait_idle()).await;
                seen
            })
        });

        let handled = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&handled);
        let elapsed = Arc::new(std::sync::Mutex::new(Duration::ZERO));
        let report = Arc::clone(&elapsed);
        Executor::new().run_with_root(move || {
            let server = spawn(move || {
                let (_endpoint, connection) = block_on_current(spawn_on_reactor(async move {
                    let endpoint =
                        Endpoint::server(config, "127.0.0.1:0".parse().unwrap()).unwrap();
                    address_tx.send(endpoint.local_addr().unwrap()).unwrap();
                    let connection = endpoint.accept().await.unwrap().await.unwrap();
                    (endpoint, connection)
                }))
                .unwrap()
                .unwrap();
                let mut admission = Http3ServerAdmission::new(1_000, handlers, 64 * 1024 * 1024);
                let settings = Arc::get_mut(&mut admission).unwrap();
                settings.transfer_timeout = TRANSFER;
                settings.limits = limits;
                let started = Instant::now();
                let _ = serve_connection(
                    connection,
                    PER_CONNECTION,
                    handlers,
                    move |request| {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Http3ServerResponse {
                            response: handler(request),
                            producer: None,
                        }
                    },
                    admission,
                );
                *report.lock().unwrap() = started.elapsed();
                0
            });
            await_task(server);
            0
        });
        let seen = client.join().unwrap();
        let elapsed = *elapsed.lock().unwrap();
        (handled.load(Ordering::SeqCst), elapsed, seen)
    })
}

#[test]
fn rapidly_reset_and_idle_streams_stay_within_the_connection_limit() {
    let (handled, elapsed, ()) = serve(2, |mut requests| async move {
        let mut idle = Vec::new();
        for index in 0..200 {
            let Ok(Ok(mut stream)) = tokio::time::timeout(
                Duration::from_millis(200),
                requests.send_request(request(&[])),
            )
            .await
            else {
                break;
            };
            if index % 2 == 0 {
                stream.stop_stream(h3::error::Code::H3_REQUEST_CANCELLED);
            } else {
                idle.push(stream);
            }
        }
    });
    assert!(handled <= PER_CONNECTION, "{handled} handlers ran");
    assert!(elapsed < BOUND, "{elapsed:?}");
}

#[test]
fn oversized_header_lists_never_reach_the_handler() {
    let (handled, elapsed, accepted) = serve(2, |mut requests| async move {
        let headers = [("x-large", "v".repeat(MAX_HTTP_HEADER_BYTES + 1))];
        let Ok(mut stream) = requests.send_request(request(&headers)).await else {
            return false;
        };
        let _ = stream.finish().await;
        matches!(stream.recv_response().await, Ok(response) if response.status().is_success())
    });
    assert!(!accepted);
    assert_eq!(handled, 0);
    assert!(elapsed < BOUND, "{elapsed:?}");
}

#[test]
fn a_trickled_body_is_cut_off_at_the_total_deadline() {
    let (handled, _, cut_off) = serve(2, |mut requests| async move {
        let mut stream = requests.send_request(request(&[])).await.unwrap();
        let started = Instant::now();
        while started.elapsed() < 3 * TRANSFER {
            if stream.send_data(Bytes::from_static(b"x")).await.is_err() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        false
    });
    assert!(cut_off, "the body was still being read");
    assert_eq!(handled, 0);
}

#[test]
fn a_stalled_upload_does_not_keep_a_complete_request_out() {
    // The stalled upload ends, empty, when its peer leaves.
    let (_, _, answered) = serve_handlers(
        1,
        ServerLimits::default(),
        None,
        echo,
        |mut requests| async move {
            let _stalled = requests.send_request(request(&[])).await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            let started = Instant::now();
            let mut stream = requests.send_request(request(&[])).await.unwrap();
            stream.finish().await.unwrap();
            assert!(stream.recv_response().await.unwrap().status().is_success());
            started.elapsed()
        },
    );
    assert!(answered < TRANSFER / 2, "waited {answered:?}");
}

#[test]
fn body_bytes_are_charged_to_the_connection_and_the_server() {
    let budget = |bytes| Arc::new(tokio::sync::Semaphore::new(bytes));
    let (share, total) = (budget(10), budget(15));
    let mut first = None;
    assert!(hold_body_bytes(&mut first, [&share, &total], 4));
    assert!(hold_body_bytes(&mut first, [&share, &total], 4));
    assert!(!hold_body_bytes(&mut first, [&share, &total], 4));
    // Another connection has its own share, up to the total of the server.
    let (other, mut second) = (budget(10), None);
    assert!(!hold_body_bytes(&mut second, [&other, &total], 8));
    assert!(hold_body_bytes(&mut second, [&other, &total], 7));
    drop((first, second));
    assert_eq!(
        [&share, &other, &total].map(|budget| budget.available_permits()),
        [10, 10, 15]
    );
}

#[test]
fn a_peer_must_take_a_response_at_a_minimum_rate() {
    let mut pace = ResponsePace::new(TRANSFER);
    let mut taken = 0;
    // Each piece arrives just in time for its own limit.
    while taken < MAX_HTTP_BUFFERED_BODY_BYTES {
        let limit = pace.limit(RESPONSE_PIECE_BYTES, TRANSFER);
        if limit < TRANSFER {
            break;
        }
        pace.waited += limit;
        taken += RESPONSE_PIECE_BYTES;
    }
    assert!(taken < 4 * RESPONSE_PIECE_BYTES, "{taken} bytes were sent");
}

#[test]
fn unproven_and_crowded_sources_do_not_take_the_last_handshake_slots() {
    use HandshakeAdmission::{Ignore, Start, Validate};
    let pending = Arc::new(PendingHandshakes::default());
    let source = |last| std::net::IpAddr::from([192, 0, 2, last]);
    let mut held = Vec::new();
    for last in 0..8 {
        assert_eq!(pending.admission(source(last), false, 16), Start);
        held.push(pending.begin(source(last)));
    }
    assert_eq!(pending.admission(source(20), false, 16), Validate);
    for _ in 0..4 {
        assert_eq!(pending.admission(source(20), true, 16), Start);
        held.push(pending.begin(source(20)));
    }
    assert_eq!(pending.admission(source(20), true, 16), Ignore);
    assert_eq!(pending.admission(source(21), true, 16), Start);
    for last in 30..33 {
        held.push(pending.begin(source(last)));
    }
    held.push(pending.begin(source(33)));
    assert_eq!(pending.admission(source(21), true, 16), Ignore);
    held.clear();
    assert!(pending.sources().is_empty());
    assert_eq!(pending.admission(source(20), false, 1), Start);
}

#[test]
fn a_handshake_source_is_the_network_a_peer_controls() {
    let source = |text: &str| handshake_source(text.parse().unwrap()).to_string();
    assert_eq!(source("2001:db8:1:2:3:4:5:6"), "2001:db8:1:2::");
    assert_eq!(source("2001:db8:1:2:ffff::1"), "2001:db8:1:2::");
    assert_eq!(source("::ffff:192.0.2.7"), "192.0.2.7");
    assert_eq!(source("192.0.2.7"), "192.0.2.7");
}

#[test]
fn a_decoded_body_is_charged_to_the_connection() {
    // Three bodies of 12 MiB fit a connection's share only while coded.
    const DECODED: usize = 12 * 1024 * 1024;
    let limits = ServerLimits {
        body_bytes: MAX_HTTP_BUFFERED_BODY_BYTES,
        ..ServerLimits::default()
    };
    let handler = |_: http::Request<Vec<u8>>| {
        // Keeps the body while the others arrive, without blocking their tasks.
        block_on_current(async { tokio::time::sleep(Duration::from_secs(1)).await }).unwrap();
        http::Response::new(Http3ResponseBody::Buffered(Vec::new()))
    };
    // Varied enough to stay well inside the expansion ratio.
    let mut state = 0x2545_f491_u32;
    let varied = (0..DECODED)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state & 0x0f) as u8
        })
        .collect();
    let coded = Bytes::from(gzip(varied));
    let (_, _, codes) = serve_handler(limits, None, handler, |mut requests| async move {
        let mut streams = Vec::new();
        for _ in 0..3 {
            let headers = [("content-encoding", "gzip".to_owned())];
            let mut stream = requests.send_request(request(&headers)).await.unwrap();
            stream.send_data(coded.clone()).await.unwrap();
            stream.finish().await.unwrap();
            streams.push(stream);
        }
        let mut codes = Vec::new();
        for mut stream in streams {
            codes.push(stream.recv_response().await.unwrap().status().as_u16());
        }
        codes.sort_unstable();
        codes
    });
    assert_eq!(codes, [200, 200, 503]);
}

#[test]
fn a_response_that_is_not_taken_is_abandoned() {
    const BODY: usize = 8 * 1024 * 1024;
    let (handled, _, received) = serve(BODY, |mut requests| async move {
        let mut stream = requests.send_request(request(&[])).await.unwrap();
        stream.finish().await.unwrap();
        // Nothing is read until the server has given up.
        tokio::time::sleep(2 * TRANSFER).await;
        let mut received = 0;
        if stream.recv_response().await.is_ok() {
            while let Ok(Some(chunk)) = stream.recv_data().await {
                received += bytes::Buf::remaining(&chunk);
            }
        }
        received
    });
    assert_eq!(handled, 1);
    assert!(received < BODY, "the whole response was held for the peer");
}

#[test]
fn the_connection_limit_does_not_bound_the_connections_of_a_whole_call() {
    let _gc_guard = crate::collector::test_support::test_guard();
    crate::http_serve::within(2 * BOUND, move || {
        let config = crate::network_transport::TlsServerConfig::from_der(
            vec![include_bytes!("../testdata/tls-loopback-cert.der").to_vec()],
            include_bytes!("../testdata/tls-loopback-key.der").to_vec(),
            false,
        )
        .unwrap()
        .into_http3_quic_config()
        .unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (address_tx, address_rx) = std::sync::mpsc::channel::<std::net::SocketAddr>();
        let client = std::thread::spawn(move || {
            let address = address_rx.recv().unwrap();
            let peers = async move {
                for _ in 0..3 {
                    let (endpoint, mut requests) = connect(address, None).await;
                    let mut stream = requests.send_request(request(&[])).await.unwrap();
                    stream.finish().await.unwrap();
                    assert!(stream.recv_response().await.unwrap().status().is_success());
                    while stream.recv_data().await.unwrap().is_some() {}
                    endpoint.close(VarInt::from_u32(0), b"done");
                    endpoint.wait_idle().await;
                }
            };
            runtime.block_on(async { tokio::time::timeout(BOUND, peers).await })
        });
        let handled = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&handled);
        Executor::new().run_with_root(move || {
            let server = spawn(move || {
                let endpoint = block_on_current(spawn_on_reactor(async move {
                    Endpoint::server(config, "127.0.0.1:0".parse().unwrap()).unwrap()
                }))
                .unwrap()
                .unwrap();
                address_tx.send(endpoint.local_addr().unwrap()).unwrap();
                serve_endpoint(endpoint, 3, 1, move |_| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Http3ServerResponse {
                        response: http::Response::new(Http3ResponseBody::Buffered(b"ok".to_vec())),
                        producer: None,
                    }
                })
                .unwrap();
                0
            });
            await_task(server);
            0
        });
        client.join().unwrap().unwrap();
        assert_eq!(handled.load(Ordering::SeqCst), 3);
    })
}

#[test]
fn a_peer_with_a_tiny_receive_window_does_not_hold_the_response_headers() {
    let (handled, _, delivered) = serve_with(2, 16 * 1024, Some(1024), |mut requests| async move {
        let mut stream = requests.send_request(request(&[])).await.unwrap();
        stream.finish().await.unwrap();
        // Nothing is read until the server has given up.
        tokio::time::sleep(2 * TRANSFER).await;
        stream.recv_response().await.is_ok()
    });
    assert_eq!(handled, 1);
    assert!(
        !delivered,
        "the response head was still waiting for the peer"
    );
}

/// Sends one request and returns the status and body of the answer.
async fn exchange(
    requests: &mut Requests,
    headers: &[(&str, String)],
    body: Vec<u8>,
) -> (u16, Vec<u8>) {
    let mut stream = requests.send_request(request(headers)).await.unwrap();
    // A refusal can stop the upload before it ends.
    if !body.is_empty() {
        let _ = stream.send_data(Bytes::from(body)).await;
    }
    let _ = stream.finish().await;
    let status = stream.recv_response().await.unwrap().status().as_u16();
    let mut answer = Vec::new();
    while let Ok(Some(mut chunk)) = stream.recv_data().await {
        let size = chunk.remaining();
        answer.extend_from_slice(&chunk.copy_to_bytes(size));
    }
    (status, answer)
}

/// Answers with the request's body, and names a coded form that reached it.
fn echo(request: http::Request<Vec<u8>>) -> http::Response<Http3ResponseBody> {
    let coded = request
        .headers()
        .contains_key(http::header::CONTENT_ENCODING);
    let body = if coded {
        b"still coded".to_vec()
    } else {
        request.into_body()
    };
    http::Response::new(Http3ResponseBody::Buffered(body))
}

/// The header fields and body of one request.
type Sent = (Vec<(&'static str, String)>, Vec<u8>);

fn statuses(limits: ServerLimits, sent: Vec<Sent>) -> (usize, Vec<(u16, Vec<u8>)>) {
    let (handled, _, answers) = serve_handler(limits, None, echo, |mut requests| async move {
        let mut answers = Vec::new();
        for (headers, body) in sent {
            answers.push(exchange(&mut requests, &headers, body).await);
        }
        answers
    });
    (handled, answers)
}

fn codes(answers: &[(u16, Vec<u8>)]) -> Vec<u16> {
    answers.iter().map(|(status, _)| *status).collect()
}

#[test]
fn headers_and_bodies_are_limited_at_the_boundary() {
    let limits = ServerLimits {
        header_count: 2,
        header_bytes: 64,
        body_bytes: 16,
        ..ServerLimits::default()
    };
    let field = |name: &'static str, size: usize| (name, "v".repeat(size));
    let (handled, answers) = statuses(
        limits,
        vec![
            (vec![field("a", 63)], Vec::new()),
            (vec![field("a", 64)], Vec::new()),
            (
                vec![field("a", 1), field("b", 1), field("c", 1)],
                Vec::new(),
            ),
            (Vec::new(), vec![b'x'; 16]),
            (Vec::new(), vec![b'x'; 17]),
            (Vec::new(), vec![b'x'; 2 * 1024 * 1024]),
        ],
    );
    assert_eq!(codes(&answers), [200, 431, 431, 200, 413, 413]);
    assert_eq!(handled, 2);
}

fn gzip(body: Vec<u8>) -> Vec<u8> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        use tokio::io::AsyncReadExt;
        let mut encoded = Vec::new();
        async_compression::tokio::bufread::GzipEncoder::new(body.as_slice())
            .read_to_end(&mut encoded)
            .await
            .unwrap();
        encoded
    })
}

#[test]
fn request_content_is_decoded_within_the_body_limit() {
    let limits = ServerLimits {
        body_bytes: 1024,
        ..ServerLimits::default()
    };
    let coded = |name: &str| vec![("content-encoding", name.to_owned())];
    let (handled, answers) = statuses(
        limits,
        vec![
            (coded("gzip"), gzip(vec![b'a'; 1024])),
            (coded("gzip"), gzip(vec![b'a'; 1025])),
            (coded("x-unknown"), b"abc".to_vec()),
            (coded("gzip"), b"not gzip".to_vec()),
        ],
    );
    assert_eq!(codes(&answers), [200, 413, 415, 400]);
    assert_eq!(answers[0].1, vec![b'a'; 1024]);
    assert_eq!(handled, 1);
}

#[test]
fn a_handler_that_asks_for_them_answers_the_refused_bodies() {
    let limits = ServerLimits {
        body_bytes: 1024,
        forward_refusals: true,
        ..ServerLimits::default()
    };
    let handler = |request: http::Request<Vec<u8>>| {
        let refusal = request.extensions().get::<BodyRefusal>();
        let text = refusal.map_or("kept", |refusal| refusal.0);
        assert_eq!(refusal.is_some(), request.body().is_empty());
        http::Response::new(Http3ResponseBody::Buffered(text.into()))
    };
    let expanding = gzip(vec![b'a'; 1025]);
    let (handled, _, answers) = serve_handler(limits, None, handler, |mut requests| async move {
        let coded = [("content-encoding", "gzip".to_owned())];
        vec![
            exchange(&mut requests, &[], vec![b'a'; 1024]).await,
            exchange(&mut requests, &[], vec![b'a'; 1025]).await,
            exchange(&mut requests, &coded, expanding).await,
            exchange(&mut requests, &coded, b"not gzip".to_vec()).await,
            exchange(&mut requests, &[], vec![b'a'; 1]).await,
        ]
    });
    let refused = b"Request body too large".to_vec();
    assert_eq!(codes(&answers), [200, 200, 200, 400, 200]);
    assert_eq!(answers[0].1, b"kept");
    assert_eq!(answers[1].1, refused);
    assert_eq!(answers[2].1, refused);
    assert_eq!(handled, 4);
}

#[test]
fn multipart_parts_are_limited_after_decoding() {
    let limits = ServerLimits {
        multipart_parts: 2,
        ..ServerLimits::default()
    };
    let form = |parts: usize| {
        let mut body = String::new();
        for index in 0..parts {
            body.push_str(&format!(
                "--b\r\nContent-Disposition: form-data; name=\"f{index}\"\r\n\r\nv\r\n"
            ));
        }
        body.push_str("--b--\r\n");
        body.into_bytes()
    };
    let kind = ("content-type", "multipart/form-data; boundary=b".to_owned());
    let coded = ("content-encoding", "gzip".to_owned());
    let (handled, answers) = statuses(
        limits,
        vec![
            (vec![kind.clone()], form(2)),
            (vec![kind.clone()], form(3)),
            (vec![kind, coded], gzip(form(3))),
        ],
    );
    assert_eq!(codes(&answers), [200, 413, 413]);
    assert_eq!(handled, 1);
}

#[test]
fn an_expired_handler_is_answered_with_503() {
    let limits = ServerLimits {
        handler_timeout: Duration::from_millis(100),
        ..ServerLimits::default()
    };
    for yields in [true, false] {
        let slow = move |_: http::Request<Vec<u8>>| {
            if yields {
                crate::executor::sleep(10_000_000_000);
            } else {
                std::thread::sleep(Duration::from_secs(1));
            }
            http::Response::new(Http3ResponseBody::Buffered(b"late".to_vec()))
        };
        let (handled, _, (status, body)) =
            serve_handler(limits, None, slow, |mut requests| async move {
                exchange(&mut requests, &[], Vec::new()).await
            });
        assert_eq!((handled, status), (1, 503), "{yields}");
        assert_ne!(body, b"late", "{yields}");
    }
}

#[test]
fn an_inner_coding_layer_over_the_limit_is_413() {
    let inner_gzip = {
        let mut stream = vec![0x1f, 0x8b, 0x08, 0, 0, 0, 0, 0, 0, 0xff];
        for _ in 0..(MAX_HTTP_BUFFERED_BODY_BYTES / 5 + 1024) {
            stream.extend_from_slice(&[0x00, 0x00, 0x00, 0xff, 0xff]);
        }
        stream.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
        stream.extend_from_slice(&[0; 8]);
        stream
    };
    let coded = ("content-encoding", "gzip, gzip".to_owned());
    let (handled, answers) = statuses(
        ServerLimits::default(),
        vec![
            (vec![coded], gzip(inner_gzip)),
            (Vec::new(), b"next".to_vec()),
        ],
    );
    assert_eq!(codes(&answers), [413, 200]);
    assert_eq!(handled, 1);
}
