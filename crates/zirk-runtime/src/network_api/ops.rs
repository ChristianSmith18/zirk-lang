//! `std.net` operations behind `(operation, handle, text, data)` entry points.
//! Typed DNS and `TLSConfiguration` have their own, so that only programs that
//! use them link their code. Error numbers are the discriminants of the Zirk enum the calling
//! declaration returns. Operations that take two texts receive them as one,
//! split at the first line feed.

use std::ffi::c_void;
use std::net::IpAddr;
use std::sync::atomic::Ordering;

use super::*;
use crate::http_api::HttpUrlOut;
use crate::network_options::{OptionError, SocketOptions};
use crate::network_transport::{DEFAULT_NETWORK_TIMEOUT, MulticastInterface};
use crate::network_values::{self, PrefixError};

const MAX_TEXT_BYTES: usize = 8 * 1024;

// `AddressError` discriminants.
const INVALID_ADDRESS: i32 = 0;
const INVALID_HOST_NAME: i32 = 2;
const INVALID_PREFIX: i32 = 3;
const HOST_BITS_SET: i32 = 4;

fn transport(error: NetworkTransportError) -> TcpApiError {
    TcpApiError::Transport(error)
}

fn parts(text: &str) -> (&str, &str) {
    text.split_once('\n').unwrap_or((text, ""))
}

/// Values were validated when the Zirk options object was built, so a failure
/// here means the text did not come from one.
fn options(text: &str) -> Result<SocketOptions, TcpApiError> {
    SocketOptions::parse(text).map_err(|_| transport(NetworkTransportError::InvalidAddress))
}

fn option_error(error: OptionError) -> i32 {
    match error {
        OptionError::InvalidTimeout => 0,
        OptionError::InvalidKeepalive => 1,
        OptionError::InvalidBufferSize => 2,
        OptionError::InvalidBacklog => 3,
        OptionError::InvalidHopLimit => 4,
        OptionError::Unknown => 0,
    }
}

fn address_operation(op: i32, text: &str) -> Result<String, i32> {
    let ip = || text.parse::<IpAddr>().map_err(|_| INVALID_ADDRESS);
    let prefix = |text: &str| {
        network_values::Prefix::parse(text).map_err(|error| match error {
            PrefixError::Invalid => INVALID_PREFIX,
            PrefixError::HostBitsSet => HOST_BITS_SET,
        })
    };
    match op {
        10 => Ok((network_values::classify(ip()?) as u8).to_string()),
        11 => network_values::host_name_to_ascii(text).ok_or(INVALID_HOST_NAME),
        12 => Ok(network_values::host_name_to_unicode(text)),
        13 => prefix(text).map(|prefix| prefix.text()),
        14 => prefix(text).map(|prefix| prefix.address.to_string()),
        15 => prefix(text).map(|prefix| prefix.length.to_string()),
        16 => {
            let (network, candidate) = parts(text);
            let candidate = candidate.parse().map_err(|_| INVALID_ADDRESS)?;
            Ok(prefix(network)?.contains(candidate).to_string())
        }
        17 => network_values::parse_scoped(text)
            .map(|(address, _)| address.to_string())
            .ok_or(INVALID_ADDRESS),
        18 => network_values::parse_scoped(text)
            .map(|(_, interface)| interface.to_owned())
            .ok_or(INVALID_ADDRESS),
        19 => text
            .parse::<std::net::Ipv4Addr>()
            .map(|address| address.to_string())
            .map_err(|_| INVALID_ADDRESS),
        20 => text
            .parse::<std::net::Ipv6Addr>()
            .map(|address| address.to_string())
            .map_err(|_| INVALID_ADDRESS),
        _ => Err(INVALID_ADDRESS),
    }
}

fn register<T>(
    registry: &Registry<T>,
    value: impl FnOnce(TaskId) -> T,
) -> Result<String, TcpApiError> {
    let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    if handle == 0
        || !insert_network_handle(registry, handle, value(crate::executor::current_task()))
    {
        return Err(transport(NetworkTransportError::CapacityExceeded));
    }
    Ok(handle.to_string())
}

fn tcp_connect(text: &str, scoped: bool) -> Result<String, TcpApiError> {
    let (settings, endpoint) = parts(text);
    let settings = options(settings)?;
    let origin = NetworkOrigin::parse(endpoint)
        .ok()
        .filter(|origin| origin.scheme() == "tcp" && origin.interface().is_some() == scoped)
        .ok_or(transport(NetworkTransportError::InvalidAddress))?;
    let grant = crate::permissions::network_grant_for("network.connect", origin.as_str())
        .map_err(|_| transport(NetworkTransportError::PermissionDenied))?;
    let stream = TcpStream::connect_origin(origin, grant, DEFAULT_NETWORK_TIMEOUT, &settings)?;
    register(streams(), |owner| OwnedTcpStream { owner, stream })
}

/// Connects to a host name resolved by the given resolver. `text` holds the
/// resolver's settings, the socket settings and the endpoint, a line each.
fn connect_resolved(tls: bool, text: &str, root: Vec<u8>) -> Result<String, TcpApiError> {
    let invalid = transport(NetworkTransportError::InvalidAddress);
    let denied = transport(NetworkTransportError::PermissionDenied);
    let (resolver, rest) = parts(text);
    let (settings, endpoint) = parts(rest);
    let settings = options(settings)?;
    let resolver = crate::dns::Resolver::parse(resolver, root).map_err(|_| invalid)?;
    if tls {
        let grant = network_connect_grant(endpoint).ok_or(denied)?;
        let grant = resolver.chosen().apply(grant).map_err(|_| denied)?;
        let stream = TlsClientStream::connect_with_socket_options(endpoint, grant, &settings)?;
        return register(tls_streams(), |owner| OwnedTlsStream {
            owner,
            stream: TlsStreamKind::Client(stream),
        });
    }
    let origin = NetworkOrigin::parse(endpoint)
        .ok()
        .filter(|origin| origin.scheme() == "tcp" && origin.interface().is_none())
        .ok_or(invalid)?;
    let grant = crate::permissions::network_grant_for("network.connect", origin.as_str())
        .map_err(|_| denied)?;
    let grant = resolver.chosen().apply(grant).map_err(|_| denied)?;
    let stream = TcpStream::connect_origin(origin, grant, DEFAULT_NETWORK_TIMEOUT, &settings)?;
    register(streams(), |owner| OwnedTcpStream { owner, stream })
}

fn tcp_listen(text: &str) -> Result<String, TcpApiError> {
    let (settings, endpoint) = parts(text);
    let settings = options(settings)?;
    let invalid = transport(NetworkTransportError::InvalidAddress);
    let origin = NetworkOrigin::parse(endpoint)
        .ok()
        .filter(|origin| origin.scheme() == "tcp" && origin.interface().is_none())
        .ok_or(invalid)?;
    let ip: IpAddr = origin.host().parse().map_err(|_| invalid)?;
    let address = std::net::SocketAddr::new(ip, origin.port());
    let grant = crate::permissions::network_grant_for("network.listen", &address.to_string())
        .map_err(|_| transport(NetworkTransportError::PermissionDenied))?;
    let listener = TcpListener::bind_with_options(address, &grant, &settings)?;
    register(listeners(), |owner| OwnedTcpListener {
        owner,
        listener: Some(listener),
    })
}

fn tls_connect(text: &str) -> Result<String, TcpApiError> {
    let (settings, endpoint) = parts(text);
    let settings = options(settings)?;
    let grant = network_connect_grant(endpoint)
        .ok_or(transport(NetworkTransportError::PermissionDenied))?;
    let stream = TlsClientStream::connect_with_socket_options(endpoint, grant, &settings)?;
    register(tls_streams(), |owner| OwnedTlsStream {
        owner,
        stream: TlsStreamKind::Client(stream),
    })
}

fn udp_open(text: &str, bind: bool) -> Result<String, TcpApiError> {
    let (settings, endpoint) = parts(text);
    let settings = options(settings)?;
    let address = parse_udp_endpoint(endpoint)?;
    let denied = transport(NetworkTransportError::PermissionDenied);
    let mut socket = if bind {
        let grant =
            crate::permissions::network_grant_for("network.udp.listen", &address.to_string())
                .map_err(|_| denied)?;
        UdpDatagramSocket::bind(address, grant, DEFAULT_NETWORK_TIMEOUT)?
    } else {
        let grant = request_udp_send_grant(address).ok_or(denied)?;
        UdpDatagramSocket::connect(address, grant, DEFAULT_NETWORK_TIMEOUT)?
    };
    socket.configure(&settings)?;
    register(udp_sockets(), |owner| OwnedUdpSocket {
        owner,
        socket: Some(socket),
    })
}

/// The index and IPv4 address of a named interface.
fn multicast_interface(name: &str, group: IpAddr) -> Result<MulticastInterface, TcpApiError> {
    let invalid = transport(NetworkTransportError::InvalidAddress);
    let index = crate::network_interfaces::interface_index(name);
    if index == 0 {
        return Err(invalid);
    }
    let v4 = if_addrs::get_if_addrs()
        .map_err(|error| transport(crate::network_cause::io(error)))?
        .into_iter()
        .filter(|interface| interface.name == name)
        .find_map(|interface| match interface.ip() {
            IpAddr::V4(address) => Some(address),
            IpAddr::V6(_) => None,
        });
    let v4 = match (group, v4) {
        (IpAddr::V4(_), None) => return Err(invalid),
        (_, v4) => v4.unwrap_or(std::net::Ipv4Addr::UNSPECIFIED),
    };
    Ok(MulticastInterface {
        name: name.to_owned(),
        index,
        v4,
    })
}

fn udp_membership(handle: u64, text: &str, join: bool) -> Result<String, TcpApiError> {
    let (group, interface) = parts(text);
    let group = parse_udp_multicast_group(group)?;
    if !zirk_runtime_core::network_policy::is_valid_interface_name(interface) {
        return Err(transport(NetworkTransportError::InvalidAddress));
    }
    let resource = format!("udp-multicast://{group}%{interface}");
    let grant = crate::permissions::network_grant_for("network.udp.send", &resource)
        .map_err(|_| transport(NetworkTransportError::PermissionDenied))?;
    let interface = multicast_interface(interface, group)?;
    with_udp_socket_mut(handle, |socket| {
        socket.replace_grant(grant);
        if join {
            socket.join_multicast_on(group, Some(&interface))
        } else {
            socket.leave_multicast_on(group, Some(&interface))
        }
    })?;
    Ok(String::new())
}

fn tcp_operation(op: i32, handle: u64, text: &str) -> Result<String, TcpApiError> {
    match op {
        40 => tcp_connect(text, false),
        41 => tcp_connect(text, true),
        42 => {
            let settings = options(text)?;
            with_stream(handle, |stream| stream.configure(&settings))?;
            Ok(String::new())
        }
        43 => with_stream(handle, |stream| Ok(stream.io().accepted().to_string())),
        44 => tcp_listen(text),
        _ => Err(transport(NetworkTransportError::InvalidAddress)),
    }
}

fn tls_operation(op: i32, handle: u64, text: &str) -> Result<String, TcpApiError> {
    match op {
        50 => tls_connect(text),
        51 => {
            let settings = options(text)?;
            with_tls_stream(handle, |stream| match stream {
                TlsStreamKind::Client(stream) => stream.configure(&settings),
                TlsStreamKind::Server(stream) => stream.configure(&settings),
            })?;
            Ok(String::new())
        }
        52 => with_tls_stream(handle, |stream| {
            Ok(match stream {
                TlsStreamKind::Client(stream) => stream.io().accepted(),
                TlsStreamKind::Server(stream) => stream.io().accepted(),
            }
            .to_string())
        }),
        _ => Err(transport(NetworkTransportError::InvalidAddress)),
    }
}

fn udp_operation(op: i32, handle: u64, text: &str) -> Result<String, TcpApiError> {
    match op {
        60 => udp_open(text, false),
        61 => udp_open(text, true),
        62 => {
            let settings = options(text)?;
            with_udp_socket_mut(handle, |socket| socket.configure(&settings))?;
            Ok(String::new())
        }
        63 => with_udp_socket(handle, |socket| Ok(socket.required_size().to_string())),
        64 => udp_membership(handle, text, true),
        65 => udp_membership(handle, text, false),
        _ => Err(transport(NetworkTransportError::InvalidAddress)),
    }
}

fn local_operation(op: i32, handle: u64, text: &str) -> Result<String, TcpApiError> {
    match op {
        70 => {
            let (settings, endpoint) = parts(text);
            let settings = options(settings)?;
            let grant = crate::permissions::network_grant_for("network.local.connect", endpoint)
                .map_err(|_| transport(NetworkTransportError::PermissionDenied))?;
            let timeout = settings.connect_timeout.unwrap_or(DEFAULT_NETWORK_TIMEOUT);
            let mut stream = LocalStream::connect(endpoint, &grant, timeout)?;
            stream.configure(&settings);
            register(local_streams(), |owner| OwnedLocalStream {
                owner,
                stream: Some(stream),
            })
        }
        71 => {
            let settings = options(text)?;
            with_local_stream_mut(handle, |stream| {
                stream.configure(&settings);
                Ok(())
            })?;
            Ok(String::new())
        }
        72 => with_local_stream_mut(handle, |stream| Ok(stream.accepted().to_string())),
        _ => Err(transport(NetworkTransportError::InvalidAddress)),
    }
}

/// One `category code` line per failed attempt of the last failed operation.
fn cause_lines() -> String {
    crate::network_cause::last()
        .iter()
        .map(|cause| format!("{} {}", cause.category, cause.code))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Roots, chain and key of one `TLSConfiguration`, framed.
const MAX_CONFIGURATION_BYTES: usize = 2 * 1024 * 1024;

/// `TLSConfiguration`: 96 validates it, 97 connects, 98 listens and 99
/// prepares the upgrade of the TCP stream `handle`. The first line of `text`
/// is the value's settings, followed for 97 by socket settings and an
/// endpoint, and for 98 by an address.
fn configured(op: i32, handle: u64, text: &str, data: &[u8]) -> Result<String, TcpApiError> {
    let denied = transport(NetworkTransportError::PermissionDenied);
    let (value, rest) = parts(text);
    let value = crate::tls_configuration::Settings::parse(value, data).map_err(transport)?;
    let opened = |stream| {
        register(tls_streams(), |owner| OwnedTlsStream {
            owner,
            stream: TlsStreamKind::Client(stream),
        })
    };
    match op {
        96 => {
            value.client()?;
            if !value.chain.is_empty() && value.roots.is_empty() {
                // Also valid as a listener's identity.
                value.server()?;
            }
            Ok(String::new())
        }
        97 => {
            let (settings, endpoint) = parts(rest);
            let settings = options(settings)?;
            let config = value.client()?;
            let grant = network_connect_grant(endpoint).ok_or(denied)?;
            let stream = TlsClientStream::connect_configured(
                endpoint,
                grant,
                config,
                value.server_name.clone(),
                &settings,
            )?;
            opened(stream)
        }
        98 => {
            let invalid = transport(NetworkTransportError::InvalidAddress);
            let origin = NetworkOrigin::parse(rest)
                .ok()
                .filter(|origin| origin.scheme() == "tcp" && origin.interface().is_none())
                .ok_or(invalid)?;
            let host = origin.host().trim_start_matches('[').trim_end_matches(']');
            let ip: IpAddr = host.parse().map_err(|_| invalid)?;
            let address = std::net::SocketAddr::new(ip, origin.port());
            let grant =
                crate::permissions::network_grant_for("network.listen", &address.to_string())
                    .map_err(|_| denied)?;
            let listener = TlsListener::bind(address, &grant, value.server()?)?;
            register(tls_listeners(), |owner| OwnedTlsListener {
                owner,
                listener: Some(listener),
            })
        }
        // 99: used by the upgrade of `handle` that follows.
        _ => {
            // Owned by the calling task, or the upgrade cannot happen.
            with_stream(handle, |_| Ok(()))?;
            crate::tls_configuration::prepare_upgrade(
                handle,
                (value.client()?, value.server_name.clone()),
            );
            Ok(String::new())
        }
    }
}

/// The most bytes an operation's `data` argument carries: a resolver's root.
const MAX_DATA_BYTES: usize = 64 * 1024;

/// Prepares the upgrade of the TCP stream `handle` under the configuration the
/// other arguments hold.
type UpgradePreparer = fn(u64, &str, &[u8]) -> Result<String, TcpApiError>;

/// Set by the `TLSConfiguration` operations. `upgrade_tls_with_configuration`
/// is a method of `TCPStream`, so naming them from here or from it would link
/// them into every program that uses TCP.
static UPGRADE_PREPARER: std::sync::OnceLock<UpgradePreparer> = std::sync::OnceLock::new();

/// The connections with TLS.
fn secure_operation(op: i32, handle: u64, text: &str) -> Result<String, i32> {
    match op {
        54 => with_tls_stream(handle, |stream| {
            Ok(matches!(stream, TlsStreamKind::Client(client) if client.resumed()).to_string())
        })
        .map_err(tls_error_code),
        _ => tls_operation(op, handle, text).map_err(tls_error_code),
    }
}

/// What carries neither TLS nor DNS: addresses, options, TCP, UDP and local
/// connections.
fn operation(op: i32, handle: u64, text: &str, data: *mut c_void) -> Result<String, i32> {
    match op {
        99 => {
            let data = super::copy_zirk_bytes_limited(data, MAX_CONFIGURATION_BYTES)
                .map(zeroize::Zeroizing::new)
                .map_err(tls_error_code)?;
            let prepare = UPGRADE_PREPARER.get().ok_or(INVALID_ADDRESS)?;
            prepare(handle, text, &data).map_err(tls_error_code)
        }
        10..=29 => address_operation(op, text),
        30 => SocketOptions::parse(text)
            .map(|_| text.to_owned())
            .map_err(option_error),
        40..=49 => tcp_operation(op, handle, text).map_err(error_code),
        60..=69 => udp_operation(op, handle, text).map_err(error_code),
        70..=79 => local_operation(op, handle, text).map_err(local_error_code),
        80 => Ok(cause_lines()),
        _ => Err(INVALID_ADDRESS),
    }
}

/// Typed DNS: 90 to 93 query, 94 and 95 connect through a chosen resolver.
fn dns_operation(op: i32, text: &str, data: *mut c_void) -> Result<String, i32> {
    crate::network_transport::register_resolver_reader(|settings, root| {
        crate::dns::Resolver::parse(settings, root)
            .ok()
            .map(crate::dns::Resolver::chosen)
    });
    let data = |code: fn(TcpApiError) -> i32| {
        super::copy_zirk_bytes_limited(data, MAX_DATA_BYTES).map_err(code)
    };
    match op {
        94 => connect_resolved(false, text, data(error_code)?).map_err(error_code),
        95 => connect_resolved(true, text, data(tls_error_code)?).map_err(tls_error_code),
        90..=93 => crate::dns::operation(op, text, data(error_code)?),
        _ => Err(INVALID_ADDRESS),
    }
}

/// `TLSConfiguration`: 96 to 98 as [`configured`] says; 100 is a new value's
/// identifier. 101 is when a certificate starts and stops being valid.
fn configuration_operation(
    op: i32,
    handle: u64,
    text: &str,
    data: *mut c_void,
) -> Result<String, i32> {
    match op {
        100 => {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            Ok(NEXT.fetch_add(1, Ordering::Relaxed).to_string())
        }
        96..=98 => {
            UPGRADE_PREPARER
                .get_or_init(|| |handle, text, data| configured(99, handle, text, data));
            let data = super::copy_zirk_bytes_limited(data, MAX_CONFIGURATION_BYTES)
                .map(zeroize::Zeroizing::new)
                .map_err(tls_error_code)?;
            configured(op, handle, text, &data).map_err(tls_error_code)
        }
        101 => {
            let data = super::copy_zirk_bytes_limited(data, MAX_CONFIGURATION_BYTES)
                .map_err(tls_error_code)?;
            crate::certificate::validity(&data)
                .map(|(from, until)| format!("{from} {until}"))
                .ok_or_else(|| {
                    tls_error_code(transport(NetworkTransportError::InvalidServerIdentity))
                })
        }
        _ => Err(INVALID_ADDRESS),
    }
}

/// Whether an operation performs I/O, and so replaces the platform cause.
fn performs_io(op: i32) -> bool {
    matches!(op, 40..=42 | 44 | 50 | 51 | 60..=62 | 64 | 65 | 70 | 71 | 91 | 94 | 95 | 97)
}

/// Reads the text, runs `body` and writes its outcome.
///
/// # Safety
/// `text` must be a live Zirk `String` and `out` writable `HttpUrlOut` storage.
unsafe fn run(
    op: i32,
    text: *const c_void,
    out: *mut HttpUrlOut,
    body: impl FnOnce(&str) -> Result<String, i32>,
) {
    crate::network_cause::begin();
    if out.is_null() {
        return;
    }
    // Copied before any allocation or suspension can move the handle.
    let text = unsafe { crate::string::borrow(text) }
        .map(|text| unsafe { text.as_str() }.to_owned())
        .filter(|text| text.len() <= MAX_TEXT_BYTES);
    let outcome = match text {
        Some(text) => body(&text),
        None => Err(INVALID_ADDRESS),
    };
    if performs_io(op) {
        crate::network_cause::settle(outcome.is_err());
    }
    let outcome = match outcome {
        Ok(value) => HttpUrlOut::ok(crate::string::alloc_owned(&value)),
        Err(error) => HttpUrlOut::error(error),
    };
    unsafe { out.write(outcome) };
}

/// Runs one `std.net` operation whose success value is a `String`. Packages
/// made before the entries below call it for all of them.
///
/// # Safety
/// `text` must be a live Zirk `String`, `data` a live `Array<Byte>`, and `out`
/// writable `HttpUrlOut` storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_network_operation(
    op: i32,
    handle: u64,
    text: *const c_void,
    data: *mut c_void,
    out: *mut HttpUrlOut,
) {
    unsafe {
        run(op, text, out, |text| match op {
            50..=59 => secure_operation(op, handle, text),
            _ => operation(op, handle, text, data),
        })
    };
}

/// The operations without TLS or DNS.
///
/// # Safety
/// As [`zirk_network_operation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_network_plain_operation(
    op: i32,
    handle: u64,
    text: *const c_void,
    data: *mut c_void,
    out: *mut HttpUrlOut,
) {
    unsafe { run(op, text, out, |text| operation(op, handle, text, data)) };
}

/// The operations of connections with TLS.
///
/// # Safety
/// As [`zirk_network_operation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_network_tls_operation(
    op: i32,
    handle: u64,
    text: *const c_void,
    _data: *mut c_void,
    out: *mut HttpUrlOut,
) {
    unsafe { run(op, text, out, |text| secure_operation(op, handle, text)) };
}

/// The typed DNS operations.
///
/// # Safety
/// As [`zirk_network_operation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_network_dns_operation(
    op: i32,
    _handle: u64,
    text: *const c_void,
    data: *mut c_void,
    out: *mut HttpUrlOut,
) {
    unsafe { run(op, text, out, |text| dns_operation(op, text, data)) };
}

/// The `TLSConfiguration` operations.
///
/// # Safety
/// As [`zirk_network_operation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_network_tls_configuration_operation(
    op: i32,
    handle: u64,
    text: *const c_void,
    data: *mut c_void,
    out: *mut HttpUrlOut,
) {
    unsafe {
        run(op, text, out, |text| {
            configuration_operation(op, handle, text, data)
        })
    };
}
