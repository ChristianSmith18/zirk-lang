//! Typed DNS queries: the resolvers, their transports, local DNSSEC
//! validation and the answer cache. Messages are parsed, serialized and
//! validated by the Hickory crates.
//!
//! Consent is the caller's: [`resolve`] is reached only after the queried name
//! is authorized, and an encrypted resolver's origin is checked here before its
//! connection, and before a cached answer of it is used.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io;
use std::marker::PhantomData;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::Stream;
use hickory_net::proto::dnssec::{Proof, TrustAnchors};
use hickory_net::proto::op::{
    DnsRequest, DnsRequestOptions, DnsResponse, Message, Query, ResponseCode,
};
use hickory_net::proto::rr::{Name, RData, Record, RecordType};
use hickory_net::runtime::{RuntimeProvider, Time, TokioRuntimeProvider};
use hickory_net::{DnsError, DnsHandle, NetError, dnssec::DnssecDnsHandle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::rustls::ClientConfig;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use zirk_runtime_core::network_policy::EffectiveNetworkGrant;

use crate::network_transport::{ChosenResolver, NetworkTransportError};

pub(crate) const MAX_RECORDS: usize = 32;
const MAX_ALIASES: usize = 8;
const MAX_ANSWER_BYTES: usize = 32 * 1024;
const QUERY_TIMEOUT: Duration = Duration::from_secs(10);
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);
/// Messages one question may cost, its validation chain included.
const MAX_EXCHANGES: usize = 64;
const MAX_CHAIN_DEPTH: usize = 16;
const NSEC3_SOFT_ITERATIONS: u16 = 100;
const NSEC3_HARD_ITERATIONS: u16 = 500;
const UDP_PAYLOAD: usize = 1232;
const MAX_CACHE_ENTRIES: usize = 256;
const MAX_CACHE_BYTES: usize = 1024 * 1024;
const MAX_POSITIVE_TTL: u32 = 3600;
const MAX_NEGATIVE_TTL: u32 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResolveError {
    InvalidName,
    PermissionDenied,
    NameNotFound,
    ServerFailure,
    AliasLimit,
    AnswerLimit,
    Timeout,
    Cancelled,
    CapacityExceeded,
    Unreachable,
    Certificate,
    Protocol,
    Bogus,
    NotSecure,
    InvalidResolver,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Policy {
    Off,
    Report,
    Require,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Security {
    Unchecked,
    Secure,
    Insecure,
    Indeterminate,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Server {
    /// The name servers the host is configured with.
    System,
    /// Unencrypted DNS to fixed addresses: the fixture form of `System`.
    #[cfg(test)]
    Plain(SocketAddr),
    Tls {
        address: SocketAddr,
        name: String,
    },
    Https {
        address: SocketAddr,
        name: String,
        path: String,
    },
}

impl Server {
    /// The origin consent must cover before this server is contacted.
    pub(crate) fn origin(&self) -> Option<String> {
        match self {
            Self::System => None,
            #[cfg(test)]
            Self::Plain(_) => None,
            Self::Tls { address, .. } => Some(format!("tls://{address}")),
            Self::Https { address, .. } => Some(format!("https://{address}")),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Resolver {
    /// Separates the cache of one resolver value from every other.
    pub id: u64,
    pub server: Server,
    pub policy: Policy,
    /// Replaces the system trust store for the resolver's certificate.
    pub root: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Data {
    Address(IpAddr),
    Name(String),
    Mx {
        preference: u16,
        exchange: String,
    },
    Txt(Vec<Vec<u8>>),
    Srv {
        priority: u16,
        weight: u16,
        port: u16,
        target: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Answer {
    pub records: Vec<Data>,
    pub security: Security,
    pub ttl: u32,
    /// False when the name itself does not exist.
    pub exists: bool,
}

/// Parses a name to query: ASCII letters, digits, hyphens and underscores in
/// labels, after IDNA for anything else.
pub(crate) fn query_name(text: &str) -> Result<String, ResolveError> {
    let trimmed = text.strip_suffix('.').unwrap_or(text);
    let ascii = if trimmed.is_ascii() {
        trimmed.to_ascii_lowercase()
    } else {
        crate::network_values::host_name_to_ascii(trimmed).ok_or(ResolveError::InvalidName)?
    };
    let valid = !ascii.is_empty()
        && ascii.len() <= 253
        && ascii.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        });
    valid.then_some(ascii).ok_or(ResolveError::InvalidName)
}

/// The name whose `PTR` records describe `address`.
pub(crate) fn reverse_name(address: IpAddr) -> String {
    match address {
        IpAddr::V4(address) => {
            let [a, b, c, d] = address.octets();
            format!("{d}.{c}.{b}.{a}.in-addr.arpa")
        }
        IpAddr::V6(address) => {
            let mut name = String::new();
            for byte in address.octets().iter().rev() {
                name.push_str(&format!("{:x}.{:x}.", byte & 0xf, byte >> 4));
            }
            name.push_str("ip6.arpa");
            name
        }
    }
}

/// A name a server sent, safe to hand to a program: the presentation form with
/// every other byte escaped, without the trailing dot.
fn presented(name: &Name) -> String {
    let text = name.to_ascii();
    let text = text.strip_suffix('.').unwrap_or(&text);
    let mut safe = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_graphic() {
            safe.push(char::from(byte));
        } else {
            safe.push_str(&format!("\\{byte:03}"));
        }
    }
    if safe.is_empty() {
        safe.push('.');
    }
    safe
}

// ---------------------------------------------------------------------------
// Transports

pub(crate) trait Clock: Send + Sync + Unpin + 'static {
    fn now() -> u64;
}

#[derive(Debug)]
pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs())
    }
}

/// Tokio's timer with the validator's notion of the date supplied by `C`.
struct ClockTimer<C>(PhantomData<C>);

#[async_trait::async_trait]
impl<C: Clock> Time for ClockTimer<C> {
    async fn delay_for(duration: Duration) {
        tokio::time::sleep(duration).await;
    }

    async fn timeout<F: 'static + Future + Send>(
        duration: Duration,
        future: F,
    ) -> Result<F::Output, io::Error> {
        tokio::time::timeout(duration, future)
            .await
            .map_err(|_| io::ErrorKind::TimedOut.into())
    }

    fn current_time() -> u64 {
        C::now()
    }
}

struct Provider<C>(TokioRuntimeProvider, PhantomData<C>);

impl<C> Clone for Provider<C> {
    fn clone(&self) -> Self {
        Self(self.0.clone(), PhantomData)
    }
}

impl<C: Clock> RuntimeProvider for Provider<C> {
    type Handle = <TokioRuntimeProvider as RuntimeProvider>::Handle;
    type Timer = ClockTimer<C>;
    type Udp = <TokioRuntimeProvider as RuntimeProvider>::Udp;
    type Tcp = <TokioRuntimeProvider as RuntimeProvider>::Tcp;

    fn create_handle(&self) -> Self::Handle {
        self.0.create_handle()
    }

    fn connect_tcp(
        &self,
        server: SocketAddr,
        bind: Option<SocketAddr>,
        timeout: Option<Duration>,
    ) -> Pin<Box<dyn Send + Future<Output = Result<Self::Tcp, io::Error>>>> {
        self.0.connect_tcp(server, bind, timeout)
    }

    fn bind_udp(
        &self,
        local: SocketAddr,
        server: SocketAddr,
    ) -> Pin<Box<dyn Send + Future<Output = Result<Self::Udp, io::Error>>>> {
        self.0.bind_udp(local, server)
    }
}

/// Sends messages to one resolver. It holds what was authorized, so no message
/// of a question, or of its validation, goes anywhere else.
struct Exchange<C> {
    server: Server,
    /// Where `System` sends, read from the host configuration.
    name_servers: Arc<[SocketAddr]>,
    tls: Option<Arc<ClientConfig>>,
    /// The encrypted connection the question's messages share.
    connection: Arc<tokio::sync::Mutex<Option<Connection>>>,
    sent: Arc<AtomicUsize>,
    /// The first transport failure, which validation would otherwise hide.
    failure: Arc<Mutex<Option<ResolveError>>>,
    provider: PhantomData<C>,
}

impl<C> Clone for Exchange<C> {
    fn clone(&self) -> Self {
        Self {
            server: self.server.clone(),
            name_servers: Arc::clone(&self.name_servers),
            tls: self.tls.clone(),
            connection: Arc::clone(&self.connection),
            sent: Arc::clone(&self.sent),
            failure: Arc::clone(&self.failure),
            provider: PhantomData,
        }
    }
}

impl<C: Clock> Exchange<C> {
    async fn exchange(&self, message: Message) -> Result<DnsResponse, ResolveError> {
        if self.sent.fetch_add(1, Ordering::Relaxed) >= MAX_EXCHANGES {
            return Err(ResolveError::AnswerLimit);
        }
        let request = message.to_vec().map_err(|_| ResolveError::Protocol)?;
        match &self.server {
            Server::System => {
                let mut outcome = Err(ResolveError::Unreachable);
                for server in self.name_servers.iter() {
                    outcome = plain(*server, &request, &message).await;
                    if outcome.is_ok() {
                        break;
                    }
                }
                outcome
            }
            #[cfg(test)]
            Server::Plain(server) => plain(*server, &request, &message).await,
            Server::Tls { .. } | Server::Https { .. } => {
                self.over_connection(request, &message).await
            }
        }
    }

    /// Sends on the question's connection, opening it first when there is
    /// none. A server may close an idle one: a message that fails on a reused
    /// connection is sent once more on a new one.
    async fn over_connection(
        &self,
        request: Vec<u8>,
        message: &Message,
    ) -> Result<DnsResponse, ResolveError> {
        let mut held = self.connection.lock().await;
        // Taken out while in use: an abandoned exchange leaves no half-read
        // stream behind.
        let mut reused = held.take();
        loop {
            let (mut connection, fresh) = match reused.take() {
                Some(connection) => (connection, false),
                None => (self.connect().await?, true),
            };
            let outcome = match (&mut connection, &self.server) {
                (Connection::Tls(stream), _) => framed(stream.as_mut(), &request, message).await,
                (
                    Connection::Https { client, .. },
                    Server::Https {
                        address,
                        name,
                        path,
                    },
                ) => https(client, name, address.port(), path, request.clone(), message).await,
                _ => Err(ResolveError::InvalidResolver),
            };
            match outcome {
                Ok(response) => {
                    *held = Some(connection);
                    return Ok(response);
                }
                Err(ResolveError::Unreachable) if !fresh => {}
                Err(error) => return Err(error),
            }
        }
    }

    async fn connect(&self) -> Result<Connection, ResolveError> {
        match &self.server {
            Server::Tls { address, name } => Ok(Connection::Tls(Box::new(
                self.secure_stream(*address, name).await?,
            ))),
            Server::Https { address, name, .. } => {
                let stream = self.secure_stream(*address, name).await?;
                let (client, connection) = h2::client::handshake(stream)
                    .await
                    .map_err(|_| ResolveError::Unreachable)?;
                let driver = Driver(tokio::spawn(async move {
                    let _ = connection.await;
                }));
                Ok(Connection::Https {
                    client,
                    _driver: driver,
                })
            }
            _ => Err(ResolveError::InvalidResolver),
        }
    }

    async fn secure_stream(
        &self,
        address: SocketAddr,
        name: &str,
    ) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, ResolveError> {
        let server_name =
            ServerName::try_from(name.to_owned()).map_err(|_| ResolveError::InvalidResolver)?;
        let config = self.tls.clone().ok_or(ResolveError::InvalidResolver)?;
        let stream = tokio::net::TcpStream::connect(address)
            .await
            .map_err(|_| ResolveError::Unreachable)?;
        tokio_rustls::TlsConnector::from(config)
            .connect(server_name, stream)
            .await
            .map_err(|_| ResolveError::Certificate)
    }
}

enum Connection {
    Tls(Box<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>),
    Https {
        client: h2::client::SendRequest<bytes::Bytes>,
        _driver: Driver,
    },
}

/// The task that moves an HTTP/2 connection's frames, ended with it.
struct Driver(tokio::task::JoinHandle<()>);

impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Accepts `bytes` only as the response to `request`.
fn response_to(bytes: Vec<u8>, request: &Message) -> Result<DnsResponse, ResolveError> {
    let response = DnsResponse::from_buffer(bytes).map_err(|_| ResolveError::Protocol)?;
    let same_question = response.queries.len() == 1
        && request.queries.first().is_some_and(|sent| {
            let got = &response.queries[0];
            got.name == sent.name && got.query_type == sent.query_type
        });
    if response.metadata.id != request.metadata.id || !same_question {
        return Err(ResolveError::Protocol);
    }
    Ok(response)
}

/// Unencrypted DNS: a datagram, repeated over TCP when the reply was cut.
async fn plain(
    server: SocketAddr,
    request: &[u8],
    message: &Message,
) -> Result<DnsResponse, ResolveError> {
    let local: SocketAddr = if server.is_ipv4() {
        (std::net::Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (std::net::Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let socket = tokio::net::UdpSocket::bind(local)
        .await
        .map_err(|_| ResolveError::Unreachable)?;
    // Connected, so only this server's datagrams are delivered.
    socket
        .connect(server)
        .await
        .map_err(|_| ResolveError::Unreachable)?;
    socket
        .send(request)
        .await
        .map_err(|_| ResolveError::Unreachable)?;
    let mut buffer = vec![0; u16::MAX as usize];
    let response = tokio::time::timeout(ATTEMPT_TIMEOUT, async {
        loop {
            let length = socket
                .recv(&mut buffer)
                .await
                .map_err(|_| ResolveError::Unreachable)?;
            // A datagram that does not answer this question is not ours.
            if let Ok(response) = response_to(buffer[..length].to_vec(), message) {
                return Ok::<_, ResolveError>(response);
            }
        }
    })
    .await
    .map_err(|_| ResolveError::Timeout)??;
    if !response.metadata.truncation {
        return Ok(response);
    }
    let mut stream = tokio::net::TcpStream::connect(server)
        .await
        .map_err(|_| ResolveError::Unreachable)?;
    framed(&mut stream, request, message).await
}

/// One message with its two-byte length, as TCP and TLS carry it.
async fn framed<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: &mut S,
    request: &[u8],
    message: &Message,
) -> Result<DnsResponse, ResolveError> {
    let length = u16::try_from(request.len()).map_err(|_| ResolveError::Protocol)?;
    let mut frame = length.to_be_bytes().to_vec();
    frame.extend_from_slice(request);
    stream
        .write_all(&frame)
        .await
        .map_err(|_| ResolveError::Unreachable)?;
    stream
        .flush()
        .await
        .map_err(|_| ResolveError::Unreachable)?;
    let length = stream
        .read_u16()
        .await
        .map_err(|_| ResolveError::Unreachable)?;
    let mut response = vec![0; usize::from(length)];
    stream
        .read_exact(&mut response)
        .await
        .map_err(|_| ResolveError::Unreachable)?;
    response_to(response, message)
}

/// RFC 8484 over HTTP/2.
async fn https(
    client: &h2::client::SendRequest<bytes::Bytes>,
    name: &str,
    port: u16,
    path: &str,
    request: Vec<u8>,
    message: &Message,
) -> Result<DnsResponse, ResolveError> {
    let lost = |_| ResolveError::Unreachable;
    let mut client = client.clone().ready().await.map_err(lost)?;
    let head = http::Request::post(format!("https://{name}:{port}{path}"))
        .header("content-type", "application/dns-message")
        .header("accept", "application/dns-message")
        .body(())
        .map_err(|_| ResolveError::InvalidResolver)?;
    let (response, mut body) = client.send_request(head, false).map_err(lost)?;
    body.send_data(request.into(), true).map_err(lost)?;
    let response = response.await.map_err(lost)?;
    if response.status() != http::StatusCode::OK {
        return Err(ResolveError::ServerFailure);
    }
    let mut body = response.into_body();
    let mut bytes = Vec::new();
    while let Some(chunk) = body.data().await {
        let chunk = chunk.map_err(lost)?;
        if bytes.len() + chunk.len() > usize::from(u16::MAX) {
            return Err(ResolveError::AnswerLimit);
        }
        bytes.extend_from_slice(&chunk);
        let _ = body.flow_control().release_capacity(chunk.len());
    }
    response_to(bytes, message)
}

impl<C: Clock> DnsHandle for Exchange<C> {
    type Response = Pin<Box<dyn Stream<Item = Result<DnsResponse, NetError>> + Send>>;
    type Runtime = Provider<C>;

    fn send(&self, request: DnsRequest) -> Self::Response {
        let exchange = self.clone();
        let (mut message, _) = request.into_parts();
        Box::pin(futures_util::stream::once(async move {
            message.metadata.id = rand_id()?;
            exchange.exchange(message).await.map_err(|error| {
                exchange
                    .failure
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get_or_insert(error);
                NetError::from("resolver exchange failed")
            })
        }))
    }
}

fn rand_id() -> Result<u16, NetError> {
    use ring::rand::SecureRandom;
    let mut bytes = [0; 2];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| NetError::from("no random source"))?;
    Ok(u16::from_be_bytes(bytes))
}

// ---------------------------------------------------------------------------
// Questions

/// What is asked for, as the parts of one resolver.
struct Question<C> {
    exchange: Exchange<C>,
    policy: Policy,
    anchors: Arc<TrustAnchors>,
}

/// What a negative reply proves. One that carries nothing to judge proves
/// nothing, whatever the aliases that led to it proved.
fn absence_proofs(authorities: &[Record], rejected: Option<Proof>) -> Vec<Proof> {
    if authorities.is_empty() && rejected.is_none() {
        return vec![Proof::Indeterminate];
    }
    authorities.iter().map(|record| record.proof).collect()
}

/// One response reduced to what a question needs.
struct Reply {
    message: Message,
    /// Set when the validator rejected the answer as not secure.
    proof: Option<Proof>,
}

impl<C: Clock> Question<C> {
    async fn send(&self, name: &Name, record_type: RecordType) -> Result<Reply, ResolveError> {
        use futures_util::StreamExt;
        let mut options = DnsRequestOptions::default();
        options.edns_payload_len = UDP_PAYLOAD as u16;
        options.max_request_depth = MAX_CHAIN_DEPTH;
        let request = DnsRequest::from_query(Query::query(name.clone(), record_type), options);
        let response = if self.policy == Policy::Off {
            self.exchange.send(request).next().await
        } else {
            DnssecDnsHandle::with_trust_anchor(self.exchange.clone(), Arc::clone(&self.anchors))
                .nsec3_iteration_limits(Some(NSEC3_SOFT_ITERATIONS), Some(NSEC3_HARD_ITERATIONS))
                .send(request)
                .next()
                .await
        };
        match response {
            Some(Ok(response)) => Ok(Reply {
                message: response.into_message(),
                proof: None,
            }),
            Some(Err(NetError::Dns(DnsError::Nsec {
                response, proof, ..
            }))) => Ok(Reply {
                message: (*response).into_message(),
                proof: Some(proof),
            }),
            _ => {
                let failure = *self
                    .exchange
                    .failure
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                Err(failure.unwrap_or(ResolveError::Bogus))
            }
        }
    }

    /// Follows aliases from `name` to the records of `record_type`.
    async fn answer(&self, name: &str, record_type: RecordType) -> Result<Answer, ResolveError> {
        let mut name =
            Name::from_ascii(format!("{name}.")).map_err(|_| ResolveError::InvalidName)?;
        let mut seen = HashSet::new();
        seen.insert(name.to_lowercase());
        let mut proofs = Vec::new();
        let mut ttl = MAX_POSITIVE_TTL;
        let mut reply = self.send(&name, record_type).await?;
        let mut asked = true;
        loop {
            let found: Vec<&Record> = reply
                .message
                .answers
                .iter()
                .filter(|record| record.name == name && record.record_type() == record_type)
                .collect();
            if !found.is_empty() {
                if found.len() > MAX_RECORDS {
                    return Err(ResolveError::AnswerLimit);
                }
                let mut records = Vec::with_capacity(found.len());
                let mut bytes = 0;
                for record in found {
                    proofs.push(record.proof);
                    ttl = ttl.min(record.ttl);
                    let (data, size) = data_of(&record.data)?;
                    bytes += size;
                    records.push(data);
                }
                if bytes > MAX_ANSWER_BYTES {
                    return Err(ResolveError::AnswerLimit);
                }
                if let Data::Mx { .. } | Data::Srv { .. } = records[0] {
                    records.sort_by_key(|record| match record {
                        Data::Mx { preference, .. } => *preference,
                        Data::Srv { priority, .. } => *priority,
                        _ => 0,
                    });
                }
                let security = self.security(&proofs, reply.proof)?;
                return Ok(Answer {
                    records,
                    security,
                    ttl,
                    exists: true,
                });
            }
            let alias = reply.message.answers.iter().find_map(|record| {
                (record.name == name).then_some(())?;
                match &record.data {
                    RData::CNAME(target) => Some((target.0.clone(), record.ttl, record.proof)),
                    _ => None,
                }
            });
            if let Some((target, alias_ttl, proof)) = alias {
                if seen.len() > MAX_ALIASES || !seen.insert(target.to_lowercase()) {
                    return Err(ResolveError::AliasLimit);
                }
                proofs.push(proof);
                ttl = ttl.min(alias_ttl);
                name = target;
                asked = false;
                continue;
            }
            // The server followed the alias only part of the way.
            if !asked {
                reply = self.send(&name, record_type).await?;
                asked = true;
                continue;
            }
            break;
        }

        let negative_ttl = reply
            .message
            .authorities
            .iter()
            .find_map(|record| match &record.data {
                RData::SOA(soa) => Some(record.ttl.min(soa.minimum)),
                _ => None,
            })
            .unwrap_or(0)
            .min(MAX_NEGATIVE_TTL)
            .min(ttl);
        let code = reply.message.metadata.response_code;
        if !matches!(code, ResponseCode::NoError | ResponseCode::NXDomain) {
            return Err(ResolveError::ServerFailure);
        }
        proofs.extend(absence_proofs(&reply.message.authorities, reply.proof));
        let security = self.security(&proofs, reply.proof)?;
        Ok(Answer {
            records: Vec::new(),
            security,
            ttl: negative_ttl,
            exists: code != ResponseCode::NXDomain,
        })
    }

    /// The weakest proof among everything the answer rests on, under the policy.
    fn security(
        &self,
        proofs: &[Proof],
        rejected: Option<Proof>,
    ) -> Result<Security, ResolveError> {
        if self.policy == Policy::Off {
            return Ok(Security::Unchecked);
        }
        let weakest = rejected
            .into_iter()
            .chain(proofs.iter().copied())
            .min_by_key(|proof| match proof {
                Proof::Bogus => 0,
                Proof::Indeterminate => 1,
                Proof::Insecure => 2,
                Proof::Secure => 3,
            })
            .unwrap_or(Proof::Indeterminate);
        // Without an anchor nothing can be said either way.
        let weakest = if self.anchors.is_empty() {
            Proof::Indeterminate
        } else {
            weakest
        };
        let security = match weakest {
            Proof::Bogus => return Err(ResolveError::Bogus),
            Proof::Secure => Security::Secure,
            Proof::Insecure => Security::Insecure,
            Proof::Indeterminate => Security::Indeterminate,
        };
        if self.policy == Policy::Require && security != Security::Secure {
            return Err(ResolveError::NotSecure);
        }
        Ok(security)
    }
}

fn data_of(data: &RData) -> Result<(Data, usize), ResolveError> {
    Ok(match data {
        RData::A(address) => (Data::Address(IpAddr::V4(address.0)), 4),
        RData::AAAA(address) => (Data::Address(IpAddr::V6(address.0)), 16),
        RData::CNAME(target) => {
            let name = presented(&target.0);
            let size = name.len();
            (Data::Name(name), size)
        }
        RData::PTR(target) => {
            let name = presented(&target.0);
            let size = name.len();
            (Data::Name(name), size)
        }
        RData::MX(mx) => {
            let exchange = presented(&mx.exchange);
            let size = exchange.len();
            (
                Data::Mx {
                    preference: mx.preference,
                    exchange,
                },
                size,
            )
        }
        RData::TXT(txt) => {
            let strings: Vec<Vec<u8>> = txt.txt_data.iter().map(|text| text.to_vec()).collect();
            let size = text_bytes(&strings);
            (Data::Txt(strings), size)
        }
        RData::SRV(srv) => {
            let target = presented(&srv.target);
            let size = target.len();
            (
                Data::Srv {
                    priority: srv.priority,
                    weight: srv.weight,
                    port: srv.port,
                    target,
                },
                size,
            )
        }
        _ => return Err(ResolveError::Protocol),
    })
}

// ---------------------------------------------------------------------------
// Cache

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    resolver: u64,
    server: Server,
    policy: Policy,
    root: Option<Vec<u8>>,
    name: String,
    record_type: u16,
}

struct Entry {
    expires: Instant,
    used: u64,
    bytes: usize,
    /// An answer or a proven absence; failures are not kept.
    answer: Answer,
}

#[derive(Default)]
pub(crate) struct Cache {
    entries: HashMap<Key, Entry>,
    bytes: usize,
    clock: u64,
}

impl Cache {
    fn get(&mut self, key: &Key, now: Instant) -> Option<Answer> {
        self.clock += 1;
        let entry = self.entries.get_mut(key)?;
        if entry.expires <= now {
            let bytes = entry.bytes;
            self.entries.remove(key);
            self.bytes -= bytes;
            return None;
        }
        entry.used = self.clock;
        let mut answer = entry.answer.clone();
        answer.ttl = answer
            .ttl
            .min(u32::try_from((entry.expires - now).as_secs()).unwrap_or(u32::MAX));
        Some(answer)
    }

    fn insert(&mut self, key: Key, answer: Answer, now: Instant) {
        let ttl = answer.ttl;
        let bytes = key.name.len()
            + key.root.as_ref().map_or(0, Vec::len)
            + answer.records.iter().map(record_bytes).sum::<usize>()
            + 128;
        if ttl == 0 || bytes > MAX_CACHE_BYTES {
            return;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.bytes -= old.bytes;
        }
        while self.entries.len() >= MAX_CACHE_ENTRIES || self.bytes + bytes > MAX_CACHE_BYTES {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| key.clone())
            else {
                return;
            };
            if let Some(old) = self.entries.remove(&oldest) {
                self.bytes -= old.bytes;
            }
        }
        self.clock += 1;
        self.bytes += bytes;
        self.entries.insert(
            key,
            Entry {
                expires: now + Duration::from_secs(u64::from(ttl)),
                used: self.clock,
                bytes,
                answer,
            },
        );
    }
}

/// What the strings of one TXT record hold, the empty ones included.
fn text_bytes(strings: &[Vec<u8>]) -> usize {
    strings
        .iter()
        .map(|text| size_of::<Vec<u8>>() + text.len())
        .sum()
}

fn record_bytes(record: &Data) -> usize {
    64 + match record {
        Data::Address(_) => 0,
        Data::Name(name) => name.len(),
        Data::Mx { exchange, .. } => exchange.len(),
        Data::Txt(strings) => text_bytes(strings),
        Data::Srv { target, .. } => target.len(),
    }
}

fn shared_cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

// ---------------------------------------------------------------------------
// Entry points

/// The name servers the host is configured with.
fn system_name_servers() -> Result<Arc<[SocketAddr]>, ResolveError> {
    let servers: Vec<SocketAddr> = configured_name_servers()
        .into_iter()
        .take(3)
        .map(|address| SocketAddr::new(address, 53))
        .collect();
    if servers.is_empty() {
        return Err(ResolveError::Unreachable);
    }
    Ok(servers.into())
}

#[cfg(unix)]
fn configured_name_servers() -> Vec<IpAddr> {
    let Ok(file) = std::fs::read("/etc/resolv.conf") else {
        return Vec::new();
    };
    // Unknown directives are skipped, not fatal.
    let (config, _) = resolv_conf::Config::parse_with_errors(&file);
    config
        .nameservers
        .iter()
        .filter_map(|server| match server {
            resolv_conf::ScopedIp::V4(address) => Some(IpAddr::V4(*address)),
            // A scoped address needs its interface, which is not carried here.
            resolv_conf::ScopedIp::V6(address, None) => Some(IpAddr::V6(*address)),
            resolv_conf::ScopedIp::V6(..) => None,
        })
        .collect()
}

#[cfg(windows)]
fn configured_name_servers() -> Vec<IpAddr> {
    let mut servers = Vec::new();
    for adapter in ipconfig::get_adapters().unwrap_or_default() {
        if adapter.oper_status() != ipconfig::OperStatus::IfOperStatusUp {
            continue;
        }
        for server in adapter.dns_servers() {
            // Site-local placeholders Windows lists without a real server.
            let placeholder = matches!(server, IpAddr::V6(v6) if v6.segments()[0] == 0xfec0);
            if !placeholder && !servers.contains(server) {
                servers.push(*server);
            }
        }
    }
    servers
}

#[cfg(not(any(unix, windows)))]
fn configured_name_servers() -> Vec<IpAddr> {
    Vec::new()
}

fn resolver_tls(
    root: Option<&[u8]>,
    server: &Server,
) -> Result<Option<Arc<ClientConfig>>, ResolveError> {
    let alpn: &[u8] = match server {
        Server::Tls { .. } => b"dot",
        Server::Https { .. } => b"h2",
        _ => return Ok(None),
    };
    let roots = match root {
        Some(root) => {
            let mut roots = tokio_rustls::rustls::RootCertStore::empty();
            roots
                .add(CertificateDer::from(root.to_vec()))
                .map_err(|_| ResolveError::InvalidResolver)?;
            Arc::new(roots)
        }
        None => crate::network_transport::platform_roots(),
    };
    let mut config = ClientConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| ResolveError::InvalidResolver)?
    .with_root_certificates(roots)
    .with_no_client_auth();
    config.alpn_protocols = vec![alpn.to_vec()];
    Ok(Some(Arc::new(config)))
}

/// Where a question is validated from and sent to. Production values come from
/// [`Environment::host`]; tests supply fixtures, their anchors and a date.
pub(crate) struct Environment<'a, C> {
    pub anchors: Arc<TrustAnchors>,
    pub cache: &'a Mutex<Cache>,
    pub now: Instant,
    pub clock: PhantomData<C>,
}

impl Environment<'static, SystemClock> {
    pub(crate) fn host() -> Self {
        Self {
            anchors: Arc::new(TrustAnchors::default()),
            cache: shared_cache(),
            now: Instant::now(),
            clock: PhantomData,
        }
    }
}

/// Consent for an encrypted resolver's own server.
pub(crate) fn authorize_server(
    server: &Server,
    grant: &EffectiveNetworkGrant,
) -> Result<(), ResolveError> {
    let Some(origin) = server.origin() else {
        return Ok(());
    };
    let address = match server {
        Server::Tls { address, .. } | Server::Https { address, .. } => *address,
        _ => return Ok(()),
    };
    grant
        .authorize_connect(&origin, address)
        .map_err(|_| ResolveError::PermissionDenied)
}

/// Answers one question for an already authorized `name`. `grant` must cover
/// the resolver's own origin, which is checked before the cache is read.
pub(crate) async fn resolve_with<C: Clock>(
    resolver: &Resolver,
    name: &str,
    record_type: RecordType,
    grant: &EffectiveNetworkGrant,
    environment: Environment<'_, C>,
) -> Result<Answer, ResolveError> {
    authorize_server(&resolver.server, grant)?;
    let key = Key {
        resolver: resolver.id,
        server: resolver.server.clone(),
        policy: resolver.policy,
        root: resolver.root.clone(),
        name: name.to_owned(),
        record_type: record_type.into(),
    };
    let lock = || {
        environment
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let present = |answer: Answer| {
        if answer.exists {
            Ok(answer)
        } else {
            Err(ResolveError::NameNotFound)
        }
    };
    if let Some(cached) = lock().get(&key, environment.now) {
        return present(cached);
    }
    let question = Question::<C> {
        exchange: Exchange {
            server: resolver.server.clone(),
            name_servers: match resolver.server {
                Server::System => system_name_servers()?,
                _ => Arc::from([]),
            },
            tls: resolver_tls(resolver.root.as_deref(), &resolver.server)?,
            connection: Arc::default(),
            sent: Arc::default(),
            failure: Arc::default(),
            provider: PhantomData,
        },
        policy: resolver.policy,
        anchors: Arc::clone(&environment.anchors),
    };
    let answer = tokio::time::timeout(QUERY_TIMEOUT, question.answer(name, record_type))
        .await
        .map_err(|_| ResolveError::Timeout)??;
    lock().insert(key, answer.clone(), environment.now);
    present(answer)
}

// ---------------------------------------------------------------------------
// The `std.net` operations

const RECORD_TYPES: &[(&str, RecordType)] = &[
    ("a", RecordType::A),
    ("aaaa", RecordType::AAAA),
    ("cname", RecordType::CNAME),
    ("mx", RecordType::MX),
    ("txt", RecordType::TXT),
    ("srv", RecordType::SRV),
    ("ptr", RecordType::PTR),
];

impl Resolver {
    /// Reads `id|kind|address|server name|path|policy`, as `DNSResolver`
    /// writes it.
    pub(crate) fn parse(settings: &str, root: Vec<u8>) -> Result<Self, ResolveError> {
        let invalid = ResolveError::InvalidResolver;
        let fields: Vec<&str> = settings.split('|').collect();
        let [id, kind, address, name, path, policy] = fields[..] else {
            return Err(invalid);
        };
        let endpoint = || {
            address
                .strip_prefix("tcp://")
                .and_then(|address| address.parse::<SocketAddr>().ok())
                .filter(|address| address.port() != 0)
                .ok_or(invalid)
        };
        let certificate_name = || {
            ServerName::try_from(name.to_owned())
                .map(|_| name.to_owned())
                .map_err(|_| invalid)
        };
        let server = match kind {
            "system" => Server::System,
            "tls" => Server::Tls {
                address: endpoint()?,
                name: certificate_name()?,
            },
            "https" => Server::Https {
                address: endpoint()?,
                name: certificate_name()?,
                path: Some(path)
                    .filter(|path| {
                        path.starts_with('/')
                            && path.len() <= 256
                            && path.bytes().all(|byte| byte.is_ascii_graphic())
                    })
                    .ok_or(invalid)?
                    .to_owned(),
            },
            _ => return Err(invalid),
        };
        Ok(Self {
            id: id.parse().map_err(|_| invalid)?,
            server,
            policy: match policy {
                "off" => Policy::Off,
                "report" => Policy::Report,
                "require" => Policy::Require,
                _ => return Err(invalid),
            },
            root: (!root.is_empty()).then_some(root),
        })
    }
}

/// Queries `name` under the current requester's consent for the name and, for
/// an encrypted resolver, for its server.
pub(crate) fn query(
    resolver: Resolver,
    name: String,
    record_type: RecordType,
) -> Result<Answer, ResolveError> {
    let denied = |_| ResolveError::PermissionDenied;
    let mut grant =
        crate::permissions::network_grant_for("network.connect", &format!("dns://{name}"))
            .map_err(denied)?;
    if let Some(origin) = resolver.server.origin() {
        grant =
            crate::permissions::network_grant_for("network.connect", &origin).map_err(denied)?;
    }
    let outcome = crate::network_future::block_on_current(async move {
        // A fresh reactor task: certificate and signature work need more
        // stack than a program's task has.
        crate::network_future::spawn_on_reactor(async move {
            resolve_with(&resolver, &name, record_type, &grant, Environment::host()).await
        })
        .await
        .unwrap_or(Err(ResolveError::Protocol))
    });
    match outcome {
        Ok(outcome) => outcome,
        Err(crate::network_future::NetworkFutureError::Cancelled) => Err(ResolveError::Cancelled),
        Err(crate::network_future::NetworkFutureError::CapacityExceeded) => {
            Err(ResolveError::CapacityExceeded)
        }
    }
}

/// The addresses of `host` for a connection, asked of a chosen resolver. The
/// connection's own consent names the host; `grant` must also cover the
/// resolver's origin.
pub(crate) async fn addresses(
    resolver: Resolver,
    host: String,
    port: u16,
    grant: Arc<EffectiveNetworkGrant>,
) -> Result<Vec<SocketAddr>, NetworkTransportError> {
    crate::network_future::spawn_on_reactor(async move {
        let name = query_name(&host).map_err(|_| NetworkTransportError::InvalidAddress)?;
        let ask =
            |record_type| resolve_with(&resolver, &name, record_type, &grant, Environment::host());
        let (six, four) =
            futures_util::future::join(ask(RecordType::AAAA), ask(RecordType::A)).await;
        let mut addresses = Vec::new();
        let mut failure = None;
        for outcome in [six, four] {
            match outcome {
                Ok(answer) => {
                    addresses.extend(answer.records.iter().filter_map(|record| match record {
                        Data::Address(address) => Some(SocketAddr::new(*address, port)),
                        _ => None,
                    }))
                }
                Err(error) => failure = Some(error),
            }
        }
        if !addresses.is_empty() {
            return Ok(addresses);
        }
        Err(match failure {
            Some(ResolveError::PermissionDenied) => NetworkTransportError::PermissionDenied,
            Some(ResolveError::Timeout) => NetworkTransportError::Timeout,
            Some(ResolveError::AnswerLimit) => NetworkTransportError::DnsResultLimit,
            _ => NetworkTransportError::DnsFailure,
        })
    })
    .await
    .map_err(|_| NetworkTransportError::DnsFailure)?
}

impl Resolver {
    /// This resolver as connections and HTTP clients hold it: nothing outside
    /// this module names how it looks a host up.
    pub(crate) fn chosen(self) -> Arc<ChosenResolver> {
        let origin = self.server.origin();
        ChosenResolver::new(origin, move |host, port, grant| {
            Box::pin(addresses(self.clone(), host, port, grant))
        })
    }
}

fn encode(answer: &Answer) -> String {
    let security = match answer.security {
        Security::Unchecked => 0,
        Security::Secure => 1,
        Security::Insecure => 2,
        Security::Indeterminate => 3,
    };
    let mut text = format!("{security} {}", answer.ttl);
    for record in &answer.records {
        text.push('\n');
        match record {
            Data::Address(address) => text.push_str(&address.to_string()),
            Data::Name(name) => text.push_str(name),
            Data::Mx {
                preference,
                exchange,
            } => text.push_str(&format!("{preference} {exchange}")),
            Data::Txt(strings) => {
                let strings: Vec<String> = strings
                    .iter()
                    .map(|string| {
                        if string.is_empty() {
                            "-".to_owned()
                        } else {
                            let bytes: Vec<String> = string.iter().map(u8::to_string).collect();
                            bytes.join(".")
                        }
                    })
                    .collect();
                text.push_str(&strings.join(" "));
            }
            Data::Srv {
                priority,
                weight,
                port,
                target,
            } => text.push_str(&format!("{priority} {weight} {port} {target}")),
        }
    }
    text
}

/// The text of an encoded TXT record.
fn decode_text(encoded: &str) -> Option<String> {
    let mut bytes = Vec::new();
    for string in encoded.split(' ').filter(|string| *string != "-") {
        for number in string.split('.') {
            bytes.push(number.parse().ok()?);
        }
    }
    String::from_utf8(bytes).ok()
}

/// Operations 90 to 93 of `std.net`. The error is the position of the variant
/// in `DNSQueryError`.
pub(crate) fn operation(op: i32, text: &str, root: Vec<u8>) -> Result<String, i32> {
    static NEXT_RESOLVER: AtomicUsize = AtomicUsize::new(1);
    let run = || -> Result<String, ResolveError> {
        match op {
            90 => Ok(NEXT_RESOLVER.fetch_add(1, Ordering::Relaxed).to_string()),
            91 => {
                let mut lines = text.splitn(3, '\n');
                let (Some(settings), Some(kind), Some(name)) =
                    (lines.next(), lines.next(), lines.next())
                else {
                    return Err(ResolveError::InvalidName);
                };
                let resolver = Resolver::parse(settings, root)?;
                let record_type = RECORD_TYPES
                    .iter()
                    .find(|(label, _)| *label == kind)
                    .map(|(_, record_type)| *record_type)
                    .ok_or(ResolveError::Protocol)?;
                let name = if record_type == RecordType::PTR {
                    reverse_name(name.parse().map_err(|_| ResolveError::InvalidName)?)
                } else {
                    query_name(name)?
                };
                query(resolver, name, record_type).map(|answer| encode(&answer))
            }
            92 => decode_text(text).ok_or(ResolveError::Protocol),
            93 => Resolver::parse(text, root).map(|_| String::new()),
            _ => Err(ResolveError::Protocol),
        }
    };
    run().map_err(|error| error as i32)
}

#[cfg(test)]
#[path = "dns_tests.rs"]
mod tests;
