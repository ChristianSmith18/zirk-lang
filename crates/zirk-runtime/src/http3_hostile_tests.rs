//! HTTP/3 connections against peers that do not follow the protocol's intent.
//! Every peer is a loopback QUIC client on its own thread.

use super::*;
use crate::executor::{Executor, await_task, spawn};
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
                let mut admission = Http3ServerAdmission::new(1_000, 4, 64 * 1024 * 1024);
                Arc::get_mut(&mut admission).unwrap().transfer_timeout = TRANSFER;
                let started = Instant::now();
                let _ = serve_connection(
                    connection,
                    PER_CONNECTION,
                    4,
                    move |_| {
                        calls.fetch_add(1, Ordering::SeqCst);
                        let mut response = http::Response::new(Http3ResponseBody::Buffered(vec![
                                b'x';
                                body_bytes
                            ]));
                        if header_bytes > 0 {
                            response.headers_mut().insert(
                                "x-large",
                                http::HeaderValue::from_bytes(&vec![b'v'; header_bytes]).unwrap(),
                            );
                        }
                        Http3ServerResponse {
                            response,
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
