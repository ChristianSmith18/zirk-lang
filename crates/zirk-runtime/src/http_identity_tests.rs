//! A client certificate reaches the listed origins and no other peer.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio_rustls::rustls::RootCertStore;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::server::WebPkiClientVerifier;
use zirk_runtime_core::http_proxy::HttpProxy;
use zirk_runtime_core::http_values::{HttpMethod, HttpRequestValues, Url};
use zirk_runtime_core::network_policy::EffectiveNetworkGrant;

use crate::executor::Executor;
use crate::http_runtime::{
    HttpClientPool, HttpProtocolPreference, HttpProtocolVersion, HttpRuntimeError, HttpTimeouts,
    HttpWebSocket,
};
use crate::network_transport::{
    ClientIdentityError, client_identity_resolver, client_tls_config_with_trust_roots,
};

const CLIENT: &[u8] = include_bytes!("../testdata/mtls-client.der");
const CLIENT_KEY: &[u8] = include_bytes!("../testdata/mtls-client-key.der");
const CLIENT_CA: &[u8] = include_bytes!("../testdata/mtls-client-ca.der");
const SERVER: &[u8] = include_bytes!("../testdata/tls-loopback-cert.der");
const SERVER_KEY: &[u8] = include_bytes!("../testdata/tls-loopback-key.der");
const SERVER_ROOT: &[u8] = include_bytes!("../testdata/tls-loopback-root.der");

/// The client certificates one server saw, one entry per request.
type Seen = Arc<Mutex<Vec<Option<Vec<u8>>>>>;

/// An HTTPS server that asks for a client certificate without requiring it.
/// It serves until the test process ends.
fn server(protocol: &'static [u8]) -> (String, u16, Seen) {
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(CLIENT_CA.to_vec())).unwrap();
    let verifier = WebPkiClientVerifier::builder(Arc::new(roots))
        .allow_unauthenticated()
        .build()
        .unwrap();
    let mut config = tokio_rustls::rustls::ServerConfig::builder()
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![CertificateDer::from(SERVER.to_vec())],
            PrivateKeyDer::try_from(SERVER_KEY.to_vec()).unwrap(),
        )
        .unwrap();
    config.alpn_protocols = vec![protocol.to_vec()];
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Seen::default();
    let record = Arc::clone(&seen);
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                loop {
                    let (socket, _) = listener.accept().await.unwrap();
                    let acceptor = acceptor.clone();
                    let record = Arc::clone(&record);
                    tokio::spawn(async move {
                        let Ok(tls) = acceptor.accept(socket).await else {
                            return;
                        };
                        let peer = tls
                            .get_ref()
                            .1
                            .peer_certificates()
                            .and_then(|chain| chain.first())
                            .map(|certificate| certificate.to_vec());
                        let service = hyper::service::service_fn(move |_| {
                            record.lock().unwrap().push(peer.clone());
                            std::future::ready(Ok::<_, std::convert::Infallible>(
                                hyper::Response::new(Full::new(Bytes::from_static(b"ok"))),
                            ))
                        });
                        if protocol == b"h2" {
                            let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                                .serve_connection(TokioIo::new(tls), service)
                                .await;
                        } else {
                            let _ = hyper::server::conn::http1::Builder::new()
                                .serve_connection(TokioIo::new(tls), service)
                                .await;
                        }
                    });
                }
            });
    });
    (format!("https://127.0.0.1:{port}"), port, seen)
}

/// A CONNECT proxy that tunnels every request it receives.
fn tunnel_proxy() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                loop {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    tokio::spawn(async move {
                        let mut head = Vec::new();
                        while !head.ends_with(b"\r\n\r\n") {
                            head.push(socket.read_u8().await.unwrap());
                        }
                        let head = String::from_utf8(head).unwrap();
                        let target = head.split(' ').nth(1).unwrap();
                        let mut upstream = tokio::net::TcpStream::connect(target).await.unwrap();
                        socket.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
                        let _ = tokio::io::copy_bidirectional(&mut socket, &mut upstream).await;
                    });
                }
            });
    });
    format!("http://127.0.0.1:{port}")
}

fn timeouts() -> HttpTimeouts {
    HttpTimeouts {
        connect: Duration::from_secs(5),
        response_headers: Duration::from_secs(5),
        response_idle: Duration::from_secs(5),
    }
}

fn pool(
    protocol: HttpProtocolPreference,
    proxy: Option<HttpProxy>,
    identity_for: &[&str],
) -> HttpClientPool {
    let tls = client_tls_config_with_trust_roots(vec![SERVER_ROOT.to_vec()], false).unwrap();
    let mut pool =
        HttpClientPool::new_shared_with_protocol(4, timeouts(), protocol, Some(tls), proxy)
            .unwrap();
    if !identity_for.is_empty() {
        let resolver = client_identity_resolver(vec![CLIENT.to_vec()], CLIENT_KEY).unwrap();
        let origins: HashSet<String> = identity_for.iter().map(|o| (*o).to_owned()).collect();
        pool.set_client_identity(origins, resolver).unwrap();
    }
    pool
}

fn get(pool: &mut HttpClientPool, origins: &[&str], url: &str) -> HttpProtocolVersion {
    let grant = EffectiveNetworkGrant::from_verified_scopes(
        origins.iter().map(|o| (*o).to_owned()),
        std::iter::empty::<String>(),
    )
    .unwrap();
    let response = pool
        .request(
            HttpRequestValues::new(HttpMethod::Get, Url::parse(url).unwrap()),
            Arc::new(grant),
        )
        .unwrap();
    assert_eq!(response.status.as_u16(), 200);
    response.protocol
}

fn taken(seen: &Seen) -> Vec<Option<Vec<u8>>> {
    std::mem::take(&mut *seen.lock().unwrap())
}

fn run(body: impl FnOnce() + Send + 'static) {
    let outcome = Executor::new().run_with_root(move || {
        body();
        0
    });
    assert!(matches!(outcome, crate::task::TaskOutcome::Value(0)));
}

fn listed_origins_only(
    alpn: &'static [u8],
    preference: HttpProtocolPreference,
    version: HttpProtocolVersion,
) {
    let (listed, _, listed_seen) = server(alpn);
    let (other, _, other_seen) = server(alpn);
    run(move || {
        let origins = [listed.as_str(), other.as_str()];
        let mut client = pool(preference, None, &[&listed]);
        for url in [&listed, &other, &listed] {
            assert_eq!(get(&mut client, &origins, &format!("{url}/")), version);
        }
        assert_eq!(taken(&listed_seen), vec![Some(CLIENT.to_vec()); 2]);
        assert_eq!(taken(&other_seen), vec![None]);

        // A client without the identity gets none of the first one's
        // connections or TLS sessions.
        let mut plain = pool(preference, None, &[]);
        get(&mut plain, &origins, &format!("{listed}/"));
        assert_eq!(taken(&listed_seen), vec![None]);

        // Another scheme, host spelling, or port is another origin.
        let mut wrong = pool(preference, None, &["https://127.0.0.1:1"]);
        get(&mut wrong, &origins, &format!("{listed}/"));
        assert_eq!(taken(&listed_seen), vec![None]);
    });
}

#[test]
fn http1_presents_the_identity_only_to_listed_origins() {
    listed_origins_only(
        b"http/1.1",
        HttpProtocolPreference::Http1,
        HttpProtocolVersion::Http1,
    );
}

#[test]
fn http2_presents_the_identity_only_to_listed_origins() {
    listed_origins_only(
        b"h2",
        HttpProtocolPreference::Http2,
        HttpProtocolVersion::Http2,
    );
}

#[test]
fn identity_crosses_a_tunnel_to_the_listed_origin_only() {
    let (listed, _, listed_seen) = server(b"http/1.1");
    let (other, _, other_seen) = server(b"http/1.1");
    let proxy = tunnel_proxy();
    run(move || {
        let origins = [listed.as_str(), other.as_str(), proxy.as_str()];
        let mut client = pool(
            HttpProtocolPreference::Auto,
            Some(HttpProxy::parse(&proxy).unwrap()),
            &[&listed],
        );
        get(&mut client, &origins, &format!("{listed}/"));
        get(&mut client, &origins, &format!("{other}/"));
        assert_eq!(taken(&listed_seen), vec![Some(CLIENT.to_vec())]);
        assert_eq!(taken(&other_seen), vec![None]);
    });
}

#[test]
fn a_tls_proxy_receives_the_identity_only_when_listed() {
    let (proxy, _, proxy_seen) = server(b"http/1.1");
    run(move || {
        let destination = "http://example.invalid:80";
        let origins = [proxy.as_str(), destination];
        for (listed, expected) in [(destination, None), (proxy.as_str(), Some(CLIENT.to_vec()))] {
            let listed = if listed == destination {
                "https://example.invalid:443"
            } else {
                listed
            };
            let mut client = pool(
                HttpProtocolPreference::Auto,
                Some(HttpProxy::parse(&proxy).unwrap()),
                &[listed],
            );
            get(&mut client, &origins, "http://example.invalid/resource");
            assert_eq!(taken(&proxy_seen), vec![expected]);
        }
    });
}

/// An HTTPS WebSocket server that asks for a client certificate and reports
/// the one each handshake presented.
fn websocket_server() -> (String, Seen) {
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(CLIENT_CA.to_vec())).unwrap();
    let verifier = WebPkiClientVerifier::builder(Arc::new(roots))
        .allow_unauthenticated()
        .build()
        .unwrap();
    let mut config = tokio_rustls::rustls::ServerConfig::builder()
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![CertificateDer::from(SERVER.to_vec())],
            PrivateKeyDer::try_from(SERVER_KEY.to_vec()).unwrap(),
        )
        .unwrap();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Seen::default();
    let record = Arc::clone(&seen);
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                use futures_util::StreamExt;
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                loop {
                    let (socket, _) = listener.accept().await.unwrap();
                    let tls = acceptor.accept(socket).await.unwrap();
                    record.lock().unwrap().push(
                        tls.get_ref()
                            .1
                            .peer_certificates()
                            .and_then(|chain| chain.first())
                            .map(|certificate| certificate.to_vec()),
                    );
                    let mut websocket = tokio_tungstenite::accept_async(tls).await.unwrap();
                    while let Some(Ok(_)) = websocket.next().await {}
                }
            });
    });
    (format!("https://127.0.0.1:{port}"), seen)
}

fn open_websocket(
    client: &HttpClientPool,
    origin: &str,
) -> Result<HttpWebSocket, HttpRuntimeError> {
    let (tls, timeouts) = client.websocket_settings(origin)?;
    let grant = EffectiveNetworkGrant::from_verified_scopes([origin.to_owned()], []).unwrap();
    HttpWebSocket::connect_with_options(
        &Url::parse(&format!("{origin}/socket")).unwrap(),
        Arc::new(grant),
        timeouts,
        tls,
        None,
        &[],
    )
}

#[test]
fn websocket_over_http1_presents_the_identity_only_to_listed_origins() {
    let (listed, listed_seen) = websocket_server();
    let (other, other_seen) = websocket_server();
    run(move || {
        let client = pool(HttpProtocolPreference::Auto, None, &[&listed]);
        for origin in [&listed, &other] {
            open_websocket(&client, origin).unwrap().close().unwrap();
        }
        assert_eq!(taken(&listed_seen), vec![Some(CLIENT.to_vec())]);
        assert_eq!(taken(&other_seen), vec![None]);
        let tunneled = pool(
            HttpProtocolPreference::Auto,
            Some(HttpProxy::parse("http://127.0.0.1:1").unwrap()),
            &[&listed],
        );
        assert!(matches!(
            open_websocket(&tunneled, &listed),
            Err(HttpRuntimeError::Protocol)
        ));
    });
}

#[test]
fn websocket_over_http2_authenticates_with_the_identity() {
    use crate::http_runtime::{HttpServerIo, serve_http2_websocket_once};

    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    run(move || {
        let origin = format!("https://{address}");
        let grant =
            EffectiveNetworkGrant::from_verified_scopes([origin.clone()], [address.to_string()])
                .unwrap();
        // This server refuses the handshake without a trusted certificate.
        let config = crate::network_transport::TlsServerConfig::from_der_with_client_auth(
            vec![SERVER.to_vec()],
            SERVER_KEY.to_vec(),
            vec![CLIENT_CA.to_vec()],
            false,
        )
        .unwrap()
        .with_alpn_protocols(vec![b"h2".to_vec()]);
        // Bound here so the client cannot arrive before the listener.
        let listener =
            crate::network_transport::TlsListener::bind(address, &grant, config).unwrap();
        let server = crate::executor::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let stream: HttpServerIo = stream.into();
            let policy = zirk_runtime_core::http_websocket::WebSocketAcceptPolicy::new(
                &["https://app.example"],
                true,
                &[],
            )
            .unwrap();
            serve_http2_websocket_once(stream, "/socket", policy, 4, |mut websocket| {
                while websocket.receive(Duration::from_secs(3))?.is_some() {}
                Ok(())
            })
            .unwrap();
            1
        });
        let client = pool(HttpProtocolPreference::Auto, None, &[&origin]);
        open_websocket(&client, &origin).unwrap().close().unwrap();
        assert_eq!(crate::executor::await_task(server), 1);
    });
}

#[test]
fn invalid_identity_material_is_rejected_with_its_reason() {
    let refused = |chain: Vec<Vec<u8>>, key: &[u8]| client_identity_resolver(chain, key).err();
    assert_eq!(
        refused(Vec::new(), CLIENT_KEY),
        Some(ClientIdentityError::InvalidCertificate)
    );
    assert_eq!(
        refused(vec![b"not a certificate".to_vec()], CLIENT_KEY),
        Some(ClientIdentityError::InvalidCertificate)
    );
    assert_eq!(
        refused(vec![CLIENT.to_vec()], b"not a key"),
        Some(ClientIdentityError::InvalidPrivateKey)
    );
    assert_eq!(
        refused(vec![CLIENT.to_vec()], SERVER_KEY),
        Some(ClientIdentityError::KeyMismatch)
    );
    assert_eq!(
        refused(vec![CLIENT.to_vec(); 65], CLIENT_KEY),
        Some(ClientIdentityError::TooLarge)
    );
}

#[cfg(feature = "http3")]
#[test]
fn http3_presents_the_identity_only_to_listed_origins() {
    use crate::http3_transport::{
        Http3ResponseBody, Http3ServerResponse, bind_server_endpoint, serve_endpoint,
    };

    let _guard = crate::collector::test_support::test_guard();
    run(|| {
        let reservation = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let requested = reservation.local_addr().unwrap();
        drop(reservation);
        let listen = EffectiveNetworkGrant::from_verified_datagram_scopes(
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
            [requested.to_string()],
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
            false,
        )
        .unwrap();
        // This server refuses the handshake without a trusted certificate.
        let config = crate::network_transport::TlsServerConfig::from_der_with_client_auth(
            vec![SERVER.to_vec()],
            SERVER_KEY.to_vec(),
            vec![CLIENT_CA.to_vec()],
            false,
        )
        .unwrap()
        .into_http3_quic_config()
        .unwrap();
        let (endpoint, address) = bind_server_endpoint(requested, &listen, config).unwrap();
        let server = crate::executor::spawn(move || {
            serve_endpoint(endpoint, 1, 3, |_| Http3ServerResponse {
                response: hyper::Response::new(Http3ResponseBody::Buffered(b"ok".to_vec())),
                producer: None,
            })
            .unwrap()
        });
        let origin = format!("https://{address}");
        let refused = |client: &mut HttpClientPool| {
            let grant = EffectiveNetworkGrant::from_verified_scopes([origin.clone()], []).unwrap();
            client
                .request(
                    HttpRequestValues::new(
                        HttpMethod::Get,
                        Url::parse(&format!("{origin}/")).unwrap(),
                    ),
                    Arc::new(grant),
                )
                .is_err()
        };
        assert!(refused(&mut pool(HttpProtocolPreference::Http3, None, &[])));
        assert!(refused(&mut pool(
            HttpProtocolPreference::Http3,
            None,
            &["https://127.0.0.1:1"]
        )));
        let mut listed = pool(HttpProtocolPreference::Http3, None, &[&origin]);
        assert_eq!(
            get(&mut listed, &[&origin], &format!("{origin}/")),
            HttpProtocolVersion::Http3
        );
        drop(listed);
        assert_eq!(crate::executor::await_task(server), 1);
    });
}

#[test]
fn a_shared_http2_client_reads_a_compressed_response() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut config = tokio_rustls::rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(SERVER.to_vec())],
            PrivateKeyDer::try_from(SERVER_KEY.to_vec()).unwrap(),
        )
        .unwrap();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                use tokio::io::AsyncReadExt;
                let mut coded = Vec::new();
                async_compression::tokio::bufread::GzipEncoder::new(&b"hello"[..])
                    .read_to_end(&mut coded)
                    .await
                    .unwrap();
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                let (socket, _) = listener.accept().await.unwrap();
                let tls = acceptor.accept(socket).await.unwrap();
                let service = hyper::service::service_fn(move |_| {
                    let mut response = hyper::Response::new(Full::new(Bytes::from(coded.clone())));
                    response
                        .headers_mut()
                        .insert("content-encoding", "gzip".parse().unwrap());
                    std::future::ready(Ok::<_, std::convert::Infallible>(response))
                });
                let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(tls), service)
                    .await;
            });
    });
    let origin = format!("https://127.0.0.1:{port}");
    run(move || {
        let mut client = pool(HttpProtocolPreference::Http2, None, &[]);
        let grant =
            Arc::new(EffectiveNetworkGrant::from_verified_scopes([origin.clone()], []).unwrap());
        let mut request =
            HttpRequestValues::new(HttpMethod::Get, Url::parse(&format!("{origin}/")).unwrap());
        client
            .ensure_shared_connection(&request, Arc::clone(&grant))
            .unwrap();
        let sender = client
            .prepare_shared_http2(&mut request, &grant)
            .unwrap()
            .expect("a shared HTTP/2 connection");
        let response = sender.send(request, &grant, client.timeouts());
        assert_eq!(
            response.map(|response| response.body),
            Ok(b"hello".to_vec())
        );
    });
}
