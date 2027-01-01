//! Several requests over one HTTP/2 connection of a server that keeps its
//! connections, chosen with TLS or begun by the client without it.

use super::*;
use crate::executor::{Executor, await_task, spawn};
use crate::http_serve::{Limits, Listener, serve_listener, within};
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use tokio::sync::watch;

const BOUND: Duration = Duration::from_secs(20);

fn limits() -> Limits {
    Limits {
        max_accepted: 10_000,
        reuse: true,
        max_connections: 8,
        max_handlers: 64,
        counts_elsewhere: true,
        header_timeout: Duration::from_secs(5),
        drain_timeout: Duration::from_secs(5),
        server: ServerLimits::default(),
    }
}

/// Runs `client` against a server that ends when it does. Returns what the
/// serving call returned, too.
fn serve<T: Send + 'static>(
    limits: Limits,
    handler: impl Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + 'static,
    client: impl AsyncFnOnce(SocketAddr, watch::Sender<bool>) -> T + Send + 'static,
) -> (Result<u64, HttpRuntimeError>, T) {
    serve_with(false, limits, handler, client)
}

fn serve_with<T: Send + 'static>(
    tls: bool,
    limits: Limits,
    handler: impl Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + 'static,
    client: impl AsyncFnOnce(SocketAddr, watch::Sender<bool>) -> T + Send + 'static,
) -> (Result<u64, HttpRuntimeError>, T) {
    let _gc_guard = crate::collector::test_support::test_guard();
    within(2 * BOUND, move || {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let address = socket.local_addr().unwrap();
        let (stop, stopped) = watch::channel(false);
        let client = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let at_end = stop.clone();
            let seen = runtime
                .block_on(async { tokio::time::timeout(BOUND, client(address, stop)).await });
            at_end.send_replace(true);
            seen.expect("the client did not finish")
        });
        let result = Arc::new(std::sync::Mutex::new(None));
        let report = Arc::clone(&result);
        Executor::new().run_with_root(move || {
            let server = spawn(move || {
                let listener = crate::network_future::block_on_current(async move {
                    let socket = tokio::net::TcpListener::from_std(socket).unwrap();
                    if tls {
                        Listener::Tls(crate::network_transport::TlsListener::from_socket(
                            socket,
                            server_identity(),
                        ))
                    } else {
                        Listener::Tcp(crate::network_transport::TcpListener::from_socket(socket))
                    }
                })
                .unwrap();
                let served = serve_listener(&listener, &limits, stopped, handler);
                *report.lock().unwrap() = Some(served);
                0
            });
            await_task(server);
            0
        });
        let seen = client.join().unwrap();
        let served = result.lock().unwrap().take().unwrap();
        (served, seen)
    })
}

fn server_identity() -> crate::network_transport::TlsServerConfig {
    crate::network_transport::TlsServerConfig::from_der(
        vec![include_bytes!("../testdata/tls-loopback-cert.der").to_vec()],
        include_bytes!("../testdata/tls-loopback-key.der").to_vec(),
        false,
    )
    .unwrap()
    .with_alpn_protocols(vec![b"h2".to_vec(), b"http/1.1".to_vec()])
}

type Client = h2::client::SendRequest<Bytes>;
type Connection = tokio::task::JoinHandle<Result<(), h2::Error>>;

async fn connect(address: SocketAddr) -> (Client, Connection) {
    let stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let (client, connection) = h2::client::handshake(stream).await.unwrap();
    (client, tokio::spawn(connection))
}

async fn connect_tls(address: SocketAddr) -> (Client, Connection) {
    use tokio_rustls::rustls;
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
    let socket = tokio::net::TcpStream::connect(address).await.unwrap();
    let stream = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(address.ip().into(), socket)
        .await
        .unwrap();
    let (client, connection) = h2::client::handshake(stream).await.unwrap();
    (client, tokio::spawn(connection))
}

async fn send(client: &Client, path: &str) -> Result<h2::client::ResponseFuture, h2::Error> {
    let request = Request::get(format!("http://localhost{path}"))
        .body(())
        .unwrap();
    let mut client = client.clone().ready().await?;
    Ok(client.send_request(request, true)?.0)
}

async fn answer(response: h2::client::ResponseFuture) -> Result<(u16, Vec<u8>), h2::Error> {
    let (parts, mut body) = response.await?.into_parts();
    let mut bytes = Vec::new();
    while let Some(piece) = body.data().await {
        let piece = piece?;
        let _ = body.flow_control().release_capacity(piece.len());
        bytes.extend_from_slice(&piece);
    }
    Ok((parts.status.as_u16(), bytes))
}

async fn get(client: &Client, path: &str) -> Result<(u16, Vec<u8>), h2::Error> {
    answer(send(client, path).await?).await
}

fn echo(request: HttpRequestValues) -> HttpResponseValues {
    if request.url.path().starts_with("/slow") {
        crate::executor::sleep(200_000_000);
    }
    simple_response(200, request.url.path().as_bytes())
}

/// Sends `count` at once and checks that each gets its own answer.
async fn many(client: &Client, prefix: &str, count: usize) {
    let mut pending = Vec::new();
    for index in 0..count {
        let path = format!("{prefix}/{index}");
        let client = client.clone();
        pending.push(tokio::spawn(async move {
            let answered = get(&client, &path).await;
            (path, answered)
        }));
    }
    for task in pending {
        let (path, answered) = task.await.unwrap();
        assert_eq!(answered.unwrap(), (200, path.into_bytes()));
    }
}

#[test]
fn answers_simultaneous_requests_over_one_connection() {
    let (served, elapsed) = serve(limits(), echo, async |address, _| {
        let (client, _connection) = connect(address).await;
        get(&client, "/first").await.unwrap();
        let started = Instant::now();
        many(&client, "/slow", 10).await;
        let elapsed = started.elapsed();
        many(&client, "/quick", 200).await;
        elapsed
    });
    assert_eq!(served.unwrap(), 211);
    // One after another they would take two seconds.
    assert!(elapsed < Duration::from_millis(1_500), "{elapsed:?}");
}

#[test]
fn answers_simultaneous_requests_over_one_tls_connection() {
    let (served, ()) = serve_with(true, limits(), echo, async |address, _| {
        let (client, _connection) = connect_tls(address).await;
        many(&client, "/slow", 10).await;
        many(&client, "/quick", 100).await;
    });
    assert_eq!(served.unwrap(), 110);
}

#[test]
fn requests_wait_for_a_handler_when_all_are_busy() {
    let running = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&most);
    let handler = move |request| {
        most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        crate::executor::sleep(20_000_000);
        running.fetch_sub(1, Ordering::SeqCst);
        echo(request)
    };
    let bounds = Limits {
        max_handlers: 2,
        ..limits()
    };
    let (served, ()) = serve(bounds, handler, async |address, _| {
        let (client, _connection) = connect(address).await;
        many(&client, "/item", 90).await;
    });
    assert_eq!(served.unwrap(), 90);
    assert_eq!(seen.load(Ordering::SeqCst), 2);
}

#[test]
fn full_connections_never_exhaust_the_tasks_of_the_program() {
    let handler = |request| {
        crate::executor::sleep(1_000_000);
        echo(request)
    };
    let bounds = Limits {
        max_connections: 64,
        ..limits()
    };
    let (served, ()) = serve(bounds, handler, async |address, _| {
        let mut connections = Vec::new();
        for _ in 0..40 {
            connections.push(tokio::spawn(async move {
                let (client, _connection) = connect(address).await;
                many(&client, "/item", 100).await;
            }));
        }
        for connection in connections {
            connection.await.unwrap();
        }
    });
    assert_eq!(served.unwrap(), 4_000);
}

#[test]
fn a_cancelled_request_does_not_affect_the_others() {
    let cancelled = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&cancelled);
    let handler = move |request: HttpRequestValues| {
        if request.url.path() == "/stuck" {
            crate::executor::sleep(15_000_000_000);
            if crate::executor::current_task_cancel_requested() {
                cancelled.fetch_add(1, Ordering::SeqCst);
            }
        }
        echo(request)
    };
    let (served, ()) = serve(limits(), handler, async |address, _| {
        let (client, _connection) = connect(address).await;
        let stuck = send(&client, "/stuck").await.unwrap();
        get(&client, "/before").await.unwrap();
        // Dropping it resets the stream.
        drop(stuck);
        many(&client, "/slow", 10).await;
    });
    assert_eq!(served.unwrap(), 12);
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

#[test]
fn a_shutdown_answers_what_is_in_flight() {
    let (served, (answered, elapsed)) = serve(limits(), echo, async |address, stop| {
        let (client, connection) = connect(address).await;
        get(&client, "/first").await.unwrap();
        let mut pending = Vec::new();
        for index in 0..5 {
            pending.push(send(&client, &format!("/slow/{index}")).await.unwrap());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let started = Instant::now();
        stop.send_replace(true);
        let mut answered = 0;
        for response in pending {
            answered += usize::from(answer(response).await.unwrap().0 == 200);
        }
        connection.await.unwrap().unwrap();
        (answered, started.elapsed())
    });
    assert_eq!(served.unwrap(), 6);
    assert_eq!(answered, 5);
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
}

#[test]
fn a_request_past_the_admitted_ones_is_refused_for_another_connection() {
    let bounds = Limits {
        max_accepted: 3,
        ..limits()
    };
    let (served, refused) = serve(bounds, echo, async |address, _| {
        let (client, _connection) = connect(address).await;
        let mut pending = Vec::new();
        for index in 0..5 {
            pending.push(send(&client, &format!("/slow/{index}")).await.unwrap());
        }
        let mut refused = 0;
        for response in pending {
            match answer(response).await {
                Ok((status, _)) => assert_eq!(status, 200),
                Err(error) => {
                    assert_eq!(error.reason(), Some(h2::Reason::REFUSED_STREAM));
                    refused += 1;
                }
            }
        }
        refused
    });
    // The listener holds one of the three for the next connection.
    assert_eq!(served.unwrap(), 2);
    assert_eq!(refused, 3);
}

#[test]
fn a_quiet_connection_gives_its_place_to_another() {
    let bounds = Limits {
        max_connections: 1,
        ..limits()
    };
    let (served, elapsed) = serve(bounds, echo, async |address, _| {
        let (first, _kept) = connect(address).await;
        get(&first, "/first").await.unwrap();
        let started = Instant::now();
        let (second, _connection) = connect(address).await;
        get(&second, "/second").await.unwrap();
        started.elapsed()
    });
    assert_eq!(served.unwrap(), 2);
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
}

#[test]
fn bodies_past_the_share_of_the_connection_take_turns() {
    const SIZE: usize = 12 * 1024 * 1024;
    let handler = |request: HttpRequestValues| {
        simple_response(200, request.body.len().to_string().as_bytes())
    };
    let (served, ()) = serve(limits(), handler, async |address, _| {
        let (client, _connection) = connect(address).await;
        let mut pending = Vec::new();
        for _ in 0..6 {
            let client = client.clone();
            pending.push(tokio::spawn(async move {
                let request = Request::post("http://localhost/upload").body(()).unwrap();
                let (response, mut body) = (client.ready().await.unwrap())
                    .send_request(request, false)
                    .unwrap();
                let mut left = Bytes::from(vec![b'x'; SIZE]);
                while !left.is_empty() {
                    body.reserve_capacity(left.len());
                    let room = std::future::poll_fn(|context| body.poll_capacity(context)).await;
                    let piece = left.split_to(room.unwrap().unwrap().min(left.len()));
                    body.send_data(piece, left.is_empty()).unwrap();
                }
                answer(response).await.unwrap()
            }));
        }
        for task in pending {
            let answered = task.await.unwrap();
            assert_eq!(answered, (200, SIZE.to_string().into_bytes()));
        }
    });
    assert_eq!(served.unwrap(), 6);
}

#[test]
fn tells_the_protocols_apart_whatever_the_pieces() {
    let (served, ()) = serve(limits(), echo, async |address, _| {
        tokio::task::spawn_blocking(move || {
            let mut stream = std::net::TcpStream::connect(address).unwrap();
            stream.set_nodelay(true).unwrap();
            let preface = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
            for piece in [&preface[..1], &preface[1..3], &preface[3..]] {
                stream.write_all(piece).unwrap();
                std::thread::sleep(Duration::from_millis(20));
            }
            stream.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).unwrap();
            let mut header = [0; 9];
            stream.read_exact(&mut header).unwrap();
            assert_eq!(header[3], 4, "the server answers with its settings");

            let mut stream = std::net::TcpStream::connect(address).unwrap();
            stream.set_nodelay(true).unwrap();
            for piece in [&b"P"[..], b"OST /x HTTP/1.1\r\nHost: localhost\r\n"] {
                stream.write_all(piece).unwrap();
                std::thread::sleep(Duration::from_millis(20));
            }
            stream
                .write_all(b"Content-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
            let mut answered = String::new();
            stream.read_to_string(&mut answered).unwrap();
            assert!(answered.starts_with("HTTP/1.1 200"), "{answered}");
        })
        .await
        .unwrap();
    });
    assert!(served.is_ok());
}
