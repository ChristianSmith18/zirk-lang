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
        shared: false,
        header_timeout: Duration::from_secs(5),
        drain_timeout: Duration::from_secs(5),
        server: ServerLimits::default(),
    }
}

/// Runs `client` against a server that ends when it does. Returns what the
/// serving call returned, too.
fn serve<T: Send + 'static>(
    limits: Limits,
    handler: impl Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + Sync + 'static,
    client: impl AsyncFnOnce(SocketAddr, watch::Sender<bool>) -> T + Send + 'static,
) -> (Result<u64, HttpRuntimeError>, T) {
    serve_with(false, limits, handler, client)
}

fn serve_with<T: Send + 'static>(
    tls: bool,
    limits: Limits,
    handler: impl Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + Sync + 'static,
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
                        Listener::Tls(Box::new(
                            crate::network_transport::TlsListener::from_socket(
                                socket,
                                server_identity(),
                            ),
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

/// Uploads `body` and returns the answer.
async fn upload(client: Client, length: bool, body: Bytes) -> Result<(u16, Vec<u8>), h2::Error> {
    let mut request = Request::post("http://localhost/upload");
    if length {
        request = request.header("content-length", body.len());
    }
    let (response, mut stream) =
        (client.ready().await?).send_request(request.body(()).unwrap(), false)?;
    let mut left = body;
    while !left.is_empty() {
        stream.reserve_capacity(left.len());
        let room = std::future::poll_fn(|context| stream.poll_capacity(context)).await;
        let Some(Ok(room)) = room else { break };
        let piece = left.split_to(room.min(left.len()));
        stream.send_data(piece, left.is_empty())?;
    }
    answer(response).await
}

fn measure(request: HttpRequestValues) -> HttpResponseValues {
    crate::executor::sleep(20_000_000);
    simple_response(200, request.body.len().to_string().as_bytes())
}

#[test]
fn bodies_past_the_share_of_the_connection_take_turns() {
    const LARGE: usize = 12 * 1024 * 1024;
    const SMALL: usize = 100 * 1024;
    let (served, ()) = serve(limits(), measure, async |address, _| {
        let (client, _connection) = connect(address).await;
        get(&client, "/first").await.unwrap();
        for (count, size) in [(6, LARGE), (90, SMALL)] {
            for length in [true, false] {
                let body = Bytes::from(vec![b'x'; size]);
                let uploads: Vec<_> = (0..count)
                    .map(|_| tokio::spawn(upload(client.clone(), length, body.clone())))
                    .collect();
                for task in uploads {
                    let answered = task.await.unwrap().unwrap();
                    assert_eq!(answered, (200, size.to_string().into_bytes()));
                }
            }
        }
    });
    assert_eq!(served.unwrap(), 193);
}

#[test]
fn a_client_that_ignores_the_end_of_the_connection_is_refused() {
    let bounds = Limits {
        max_connections: 2,
        ..limits()
    };
    let (served, refused) = serve(bounds, echo, async |address, _| {
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let frame = |kind: u8, flags: u8, stream: u32, payload: &[u8]| {
            let mut bytes = (payload.len() as u32).to_be_bytes()[1..].to_vec();
            bytes.extend([kind, flags]);
            bytes.extend(stream.to_be_bytes());
            bytes.extend(payload);
            bytes
        };
        let mut opening = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
        opening.extend(frame(4, 0, 0, &[]));
        stream.write_all(&opening).await.unwrap();
        // Never answers a ping, so the server cannot tell it what was last.
        let mut block = vec![0x82, 0x86, 0x84, 0x01, 9];
        block.extend(b"localhost");
        let (mut received, mut refused) = (Vec::new(), 0);
        for index in 0..1_300u32 {
            let request = frame(1, 5, index * 2 + 1, &block);
            if stream.write_all(&request).await.is_err() {
                break;
            }
            let id = index * 2 + 1;
            // Until this one is answered or refused.
            'answered: loop {
                while received.len() >= 9 {
                    let head: [u8; 9] = received[..9].try_into().unwrap();
                    let length = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
                    if received.len() < 9 + length {
                        break;
                    }
                    received.drain(..9 + length);
                    let of = u32::from_be_bytes(head[5..].try_into().unwrap());
                    if of == id && head[3] == 3 {
                        refused += 1;
                        break 'answered;
                    }
                    if of == id && head[4] & 1 == 1 {
                        break 'answered;
                    }
                }
                let mut piece = [0; 4096];
                match stream.read(&mut piece).await {
                    Ok(count) if count > 0 => received.extend_from_slice(&piece[..count]),
                    _ => return refused,
                }
            }
        }
        refused
    });
    let served = served.unwrap();
    assert!((1_000..=1_100).contains(&served), "{served} were served");
    assert!(refused > 0);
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

/// Sends `bytes` over a connection of its own and returns the status.
async fn send_body(address: SocketAddr, http2: bool, bytes: usize) -> u16 {
    if http2 {
        let (client, _connection) = connect(address).await;
        let mut client = client.ready().await.unwrap();
        let request = Request::post("http://localhost/upload").body(()).unwrap();
        let (response, mut body) = client.send_request(request, false).unwrap();
        let mut left = bytes;
        while left > 0 {
            body.reserve_capacity(left);
            let room = std::future::poll_fn(|context| body.poll_capacity(context)).await;
            let size = room.unwrap().unwrap().min(left);
            left -= size;
            body.send_data(vec![b'x'; size].into(), left == 0).unwrap();
        }
        return response.await.unwrap().status().as_u16();
    }
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let head =
        format!("POST /upload HTTP/1.1\r\nhost: localhost\r\ncontent-length: {bytes}\r\n\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(&vec![b'x'; bytes]).await.unwrap();
    let mut status = [0; 12];
    stream.read_exact(&mut status).await.unwrap();
    String::from_utf8_lossy(&status[9..]).parse().unwrap()
}

/// The bodies of all the connections share the memory of the server: here,
/// only one of the large ones fits.
#[test]
fn large_bodies_wait_for_each_other_and_small_ones_do_not() {
    const LARGE: usize = 1024 * 1024;
    for http2 in [false, true] {
        let running = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let small = Arc::new(AtomicUsize::new(0));
        let (seen, small_seen) = (Arc::clone(&most), Arc::clone(&small));
        let handler = move |request: HttpRequestValues| {
            if request.body.len() < LARGE {
                small.fetch_add(1, Ordering::SeqCst);
                crate::executor::sleep(20_000_000);
                return echo(request);
            }
            most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            crate::executor::sleep(20_000_000);
            running.fetch_sub(1, Ordering::SeqCst);
            echo(request)
        };
        let bounds = Limits {
            max_connections: 32,
            server: ServerLimits {
                body_bytes: LARGE,
                body_memory: LARGE,
                ..ServerLimits::default()
            },
            ..limits()
        };
        let (served, ()) = serve(bounds, handler, async move |address, _| {
            let sent: Vec<_> = (0..12)
                .map(|index| if index % 2 == 0 { LARGE } else { 1_000 })
                .map(|bytes| tokio::spawn(send_body(address, http2, bytes)))
                .collect();
            for answer in sent {
                assert_eq!(answer.await.unwrap(), 200);
            }
        });
        assert_eq!(served.unwrap(), 12);
        assert_eq!(seen.load(Ordering::SeqCst), 1);
        assert_eq!(small_seen.load(Ordering::SeqCst), 6);
    }
}
