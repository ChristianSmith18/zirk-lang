//! The native side of `TLSConfiguration`. A value's built configuration is kept
//! under the value's identifier, because a session can be resumed only through
//! the configuration that received it: each value has its own cache, so no
//! session crosses identities, trust settings or server names.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use tokio_rustls::rustls::client::{ClientConfig, Resumption};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{RootCertStore, SupportedProtocolVersion, version};

use crate::network_transport::{
    ClientIdentityError, NetworkTransportError, TlsServerConfig, client_identity_resolver,
    validate_tls_alpn_protocols,
};

const MAX_CERTIFICATES: usize = 64;
/// Values whose configuration, and so whose sessions, are kept at once.
const MAX_KEPT: usize = 64;
/// Sessions one value remembers.
const MAX_SESSIONS: usize = 32;

/// The settings of one value, decoded from what `TLSConfiguration` writes: a
/// text `id|min|max|resumption|server name` and a length-prefixed blob holding
/// the roots, the certificate chain, the key and the protocol names.
pub(crate) struct Settings {
    pub id: u64,
    /// The protocol bounds: 12 or 13 each, the minimum not above the maximum.
    pub min: u8,
    pub max: u8,
    pub resumption: bool,
    pub server_name: Option<ServerName<'static>>,
    pub roots: Vec<Vec<u8>>,
    pub chain: Vec<Vec<u8>>,
    pub key: zeroize::Zeroizing<Vec<u8>>,
    pub protocols: Vec<Vec<u8>>,
}

fn blocks(data: &mut &[u8]) -> Option<Vec<Vec<u8>>> {
    let count = length(data)?;
    if count > MAX_CERTIFICATES {
        return None;
    }
    (0..count).map(|_| block(data)).collect()
}

fn length(data: &mut &[u8]) -> Option<usize> {
    let (head, rest) = data.split_first_chunk::<4>()?;
    *data = rest;
    usize::try_from(u32::from_le_bytes(*head)).ok()
}

fn block(data: &mut &[u8]) -> Option<Vec<u8>> {
    let size = length(data)?;
    let (head, rest) = data.split_at_checked(size)?;
    *data = rest;
    Some(head.to_vec())
}

/// The configuration a TCP stream's next upgrade uses, held between the two
/// native calls `upgrade_tls_with_configuration` makes back to back.
pub(crate) type Upgrade = (Arc<ClientConfig>, Option<ServerName<'static>>);

/// Keyed by stream handle, which is never reused and is checked for ownership
/// by the upgrade itself.
fn pending() -> std::sync::MutexGuard<'static, HashMap<u64, Upgrade>> {
    static PENDING: OnceLock<Mutex<HashMap<u64, Upgrade>>> = OnceLock::new();
    PENDING
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn prepare_upgrade(stream: u64, upgrade: Upgrade) {
    pending().insert(stream, upgrade);
}

pub(crate) fn take_upgrade(stream: u64) -> Option<Upgrade> {
    pending().remove(&stream)
}

impl Settings {
    pub(crate) fn parse(text: &str, mut data: &[u8]) -> Result<Self, NetworkTransportError> {
        let invalid = NetworkTransportError::InvalidAddress;
        let fields: Vec<&str> = text.split('|').collect();
        let [id, min, max, resumption, name] = fields[..] else {
            return Err(invalid);
        };
        let version = |text: &str| match text {
            "12" => Ok(12),
            "13" => Ok(13),
            _ => Err(NetworkTransportError::InvalidTlsConfiguration),
        };
        let (min, max): (u8, u8) = (version(min)?, version(max)?);
        if min > max {
            return Err(NetworkTransportError::InvalidTlsConfiguration);
        }
        let server_name = match name {
            "" => None,
            name => Some(
                ServerName::try_from(name.to_owned())
                    .map_err(|_| NetworkTransportError::InvalidServerName)?,
            ),
        };
        let roots = blocks(&mut data).ok_or(invalid)?;
        let chain = blocks(&mut data).ok_or(invalid)?;
        let key = zeroize::Zeroizing::new(block(&mut data).ok_or(invalid)?);
        let protocols = blocks(&mut data).ok_or(invalid)?;
        if !protocols.is_empty() {
            validate_tls_alpn_protocols(&protocols)?;
        }
        if chain.is_empty() != key.is_empty() {
            return Err(NetworkTransportError::InvalidTlsConfiguration);
        }
        Ok(Self {
            id: id.parse().map_err(|_| invalid)?,
            min,
            max,
            resumption: resumption == "true",
            server_name,
            roots,
            chain,
            key,
            protocols,
        })
    }

    fn versions(&self) -> &'static [&'static SupportedProtocolVersion] {
        static TLS12: [&SupportedProtocolVersion; 1] = [&version::TLS12];
        static BOTH: [&SupportedProtocolVersion; 2] = [&version::TLS13, &version::TLS12];
        static TLS13: [&SupportedProtocolVersion; 1] = [&version::TLS13];
        match (self.min, self.max) {
            (12, 12) => &TLS12,
            (12, _) => &BOTH,
            _ => &TLS13,
        }
    }

    fn build_client(&self) -> Result<ClientConfig, NetworkTransportError> {
        let roots = if self.roots.is_empty() {
            crate::network_transport::platform_roots()
        } else {
            let mut roots = RootCertStore::empty();
            for root in &self.roots {
                roots
                    .add(CertificateDer::from(root.clone()))
                    .map_err(|_| NetworkTransportError::CertificateStore)?;
            }
            Arc::new(roots)
        };
        if roots.is_empty() {
            return Err(NetworkTransportError::CertificateStore);
        }
        let versions = self.versions();
        let mut config = ClientConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(versions)
        .map_err(|_| NetworkTransportError::TlsHandshake)?
        .with_root_certificates(roots)
        .with_no_client_auth();
        if !self.chain.is_empty() {
            config.client_auth_cert_resolver =
                client_identity_resolver(self.chain.clone(), &self.key).map_err(
                    |error| match error {
                        ClientIdentityError::KeyMismatch => NetworkTransportError::KeyMismatch,
                        _ => NetworkTransportError::InvalidTlsConfiguration,
                    },
                )?;
        }
        config.alpn_protocols = self.protocols.clone();
        config.enable_early_data = false;
        config.resumption = if self.resumption {
            Resumption::in_memory_sessions(MAX_SESSIONS)
        } else {
            Resumption::disabled()
        };
        Ok(config)
    }

    /// The client configuration of this value, the same one for as long as it
    /// is kept.
    pub(crate) fn client(&self) -> Result<Arc<ClientConfig>, NetworkTransportError> {
        type Kept = HashMap<u64, (u64, Arc<ClientConfig>)>;
        static KEPT: OnceLock<Mutex<Kept>> = OnceLock::new();
        static CLOCK: AtomicU64 = AtomicU64::new(0);
        let used = CLOCK.fetch_add(1, Ordering::Relaxed);
        let kept = || {
            KEPT.get_or_init(Mutex::default)
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        if let Some(entry) = kept().get_mut(&self.id) {
            entry.0 = used;
            return Ok(Arc::clone(&entry.1));
        }
        let config = Arc::new(self.build_client()?);
        let mut kept = kept();
        if kept.len() >= MAX_KEPT
            && let Some(oldest) = kept
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(id, _)| *id)
        {
            kept.remove(&oldest);
        }
        Ok(Arc::clone(&kept.entry(self.id).or_insert((used, config)).1))
    }

    /// The server configuration of this value. Trust roots, when given, are
    /// required of every client's certificate.
    pub(crate) fn server(&self) -> Result<TlsServerConfig, NetworkTransportError> {
        if self.chain.is_empty() {
            return Err(NetworkTransportError::InvalidServerIdentity);
        }
        let chain = self.chain.clone();
        let key = self.key.to_vec();
        let config = TlsServerConfig::with_versions(chain, key, &self.roots, self.versions())?;
        let config = config.with_alpn_protocols(self.protocols.clone());
        Ok(if self.resumption {
            config
        } else {
            config.without_resumption()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_rustls::rustls::{ClientConnection, HandshakeKind, ServerConfig, ServerConnection};

    fn settings(id: u64, resumption: bool, serves: bool) -> Settings {
        let certificate = include_bytes!("../testdata/tls-loopback-cert.der").to_vec();
        let key = include_bytes!("../testdata/tls-loopback-key.der").to_vec();
        Settings {
            id,
            min: 13,
            max: 13,
            resumption,
            server_name: None,
            roots: if serves {
                Vec::new()
            } else {
                vec![include_bytes!("../testdata/tls-loopback-root.der").to_vec()]
            },
            chain: if serves {
                vec![certificate]
            } else {
                Vec::new()
            },
            key: zeroize::Zeroizing::new(if serves { key } else { Vec::new() }),
            protocols: Vec::new(),
        }
    }

    fn handshake(client: &Arc<ClientConfig>, server: &Arc<ServerConfig>) -> HandshakeKind {
        let name = ServerName::try_from("127.0.0.1").unwrap();
        let mut client = ClientConnection::new(Arc::clone(client), name).unwrap();
        let mut server = ServerConnection::new(Arc::clone(server)).unwrap();
        // A few rounds deliver the handshake and then the session tickets.
        for _ in 0..6 {
            let mut wire = Vec::new();
            while client.wants_write() {
                client.write_tls(&mut wire).unwrap();
            }
            let mut wire = wire.as_slice();
            while !wire.is_empty() {
                server.read_tls(&mut wire).unwrap();
                server.process_new_packets().unwrap();
            }
            let mut wire = Vec::new();
            while server.wants_write() {
                server.write_tls(&mut wire).unwrap();
            }
            let mut wire = wire.as_slice();
            while !wire.is_empty() {
                client.read_tls(&mut wire).unwrap();
                client.process_new_packets().unwrap();
            }
        }
        client.handshake_kind().unwrap()
    }

    #[test]
    fn sessions_stay_with_the_value_that_received_them() {
        let server = settings(9_000, true, true).server().unwrap().rustls();
        let first = settings(9_001, true, false).client().unwrap();
        assert_eq!(handshake(&first, &server), HandshakeKind::Full);
        // The same value, asked for again, resumes.
        let again = settings(9_001, true, false).client().unwrap();
        assert_eq!(handshake(&again, &server), HandshakeKind::Resumed);
        let other = settings(9_002, true, false).client().unwrap();
        assert_eq!(handshake(&other, &server), HandshakeKind::Full);

        let never = settings(9_003, false, false).client().unwrap();
        assert_eq!(handshake(&never, &server), HandshakeKind::Full);
        assert_eq!(handshake(&never, &server), HandshakeKind::Full);

        // A listener that does not resume makes every handshake a full one.
        let forgetful = settings(9_004, false, true).server().unwrap().rustls();
        let eager = settings(9_005, true, false).client().unwrap();
        assert_eq!(handshake(&eager, &forgetful), HandshakeKind::Full);
        assert_eq!(handshake(&eager, &forgetful), HandshakeKind::Full);
    }

    #[test]
    fn malformed_settings_are_refused() {
        for (text, data) in [
            ("1|13|13|false|", &[][..]),
            ("x|13|13|false|", &[0; 16][..]),
            ("1|13|13|false|not a name", &[0; 16][..]),
            ("1|13|13|false|", &[255; 16][..]),
            ("1|13|12|false|", &[0; 16][..]),
            ("1|11|13|false|", &[0; 16][..]),
        ] {
            assert!(Settings::parse(text, data).is_err(), "{text}");
        }
        assert!(Settings::parse("1|12|13|false|", &[0; 16]).is_ok());
    }
}
