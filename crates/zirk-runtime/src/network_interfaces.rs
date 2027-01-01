//! Bounded, immutable snapshots of host network interface metadata.
//!
//! Callers must authorize interface inspection before invoking
//! [`snapshot_network_interfaces`]. The snapshot is metadata only and does
//! not grant bind, connect, or interface-selection authority.

use std::net::IpAddr;

use crate::network_transport::NetworkTransportError;
use zirk_runtime_core::network_policy::EffectiveNetworkGrant;

pub const MAX_NETWORK_INTERFACE_RECORDS: usize = 256;
pub const MAX_NETWORK_INTERFACE_NAME_BYTES: usize = 256;

/// The host's index of a network interface, or 0 when it has none by that name.
#[cfg(unix)]
pub(crate) fn interface_index(name: &str) -> u32 {
    let Ok(name) = std::ffi::CString::new(name) else {
        return 0;
    };
    // SAFETY: `name` is a NUL-terminated string that outlives the call.
    unsafe { libc::if_nametoindex(name.as_ptr()) }
}

/// Windows zone identifiers are the numeric interface index.
#[cfg(not(unix))]
pub(crate) fn interface_index(name: &str) -> u32 {
    name.parse().unwrap_or(0)
}

/// One address assigned to an interface at snapshot time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkInterfaceAddress {
    pub name: String,
    pub index: Option<u32>,
    pub operational_status: NetworkInterfaceStatus,
    pub is_loopback: bool,
    pub is_point_to_point: bool,
    pub address: IpAddr,
    pub prefix_length: u8,
    /// The interface index for IPv6 link-local addresses, where a zone is
    /// required to disambiguate the address. `None` for all other addresses.
    pub scope_id: Option<u32>,
}

/// Normalized operational state from RFC 2863.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkInterfaceStatus {
    Up,
    Down,
    Testing,
    Unknown,
    Dormant,
    NotPresent,
    LowerLayerDown,
}

impl NetworkInterfaceStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Testing => "testing",
            Self::Unknown => "unknown",
            Self::Dormant => "dormant",
            Self::NotPresent => "not_present",
            Self::LowerLayerDown => "lower_layer_down",
        }
    }
}

/// Whether `address` is the broadcast address of one of `networks`, each an
/// interface address with its prefix length. `/31` and `/32` networks have no
/// broadcast address.
pub(crate) fn is_directed_broadcast(
    address: std::net::Ipv4Addr,
    networks: &[(std::net::Ipv4Addr, u8)],
) -> bool {
    networks.iter().any(|&(host, prefix)| {
        (1..31).contains(&prefix) && u32::from(address) == u32::from(host) | (u32::MAX >> prefix)
    })
}

/// Whether a datagram to `address` reaches more than one host: the limited
/// broadcast address, or the broadcast address of a network this host is on.
/// The interfaces are read for this decision only and never exposed.
pub(crate) fn is_broadcast_destination(address: IpAddr) -> bool {
    // Without the interfaces it could be one, so it needs the approval.
    broadcast_destination(address, || Some(host_networks()?.into())).unwrap_or(true)
}

/// Like [`is_broadcast_destination`], with a reading of the interfaces up to a
/// second old. Only for a socket the operating system does not let broadcast,
/// where the answer chooses the error and not what may be sent.
pub(crate) fn is_broadcast_destination_recent(address: IpAddr) -> bool {
    broadcast_destination(address, recent_host_networks).unwrap_or(false)
}

type Networks = std::sync::Arc<[(std::net::Ipv4Addr, u8)]>;

/// `None` when that depends on the networks and they cannot be read.
fn broadcast_destination(
    address: IpAddr,
    networks: impl FnOnce() -> Option<Networks>,
) -> Option<bool> {
    // A dual-stack socket sends to an IPv4-mapped address over IPv4.
    let IpAddr::V4(address) = address.to_canonical() else {
        return Some(false);
    };
    if address.is_broadcast() {
        return Some(true);
    }
    // A broadcast address has every host bit set, and a network that has one
    // has at least two host bits.
    if address.octets()[3] & 3 != 3 {
        return Some(false);
    }
    networks().map(|networks| is_directed_broadcast(address, &networks))
}

fn host_networks() -> Option<Vec<(std::net::Ipv4Addr, u8)>> {
    let interfaces = if_addrs::get_if_addrs().ok()?;
    Some(
        interfaces
            .into_iter()
            .filter_map(|interface| match interface.addr {
                if_addrs::IfAddr::V4(v4) => Some((v4.ip, v4.prefixlen)),
                if_addrs::IfAddr::V6(_) => None,
            })
            .collect(),
    )
}

/// A failed reading is not kept.
fn recent_host_networks() -> Option<Networks> {
    const FRESH_FOR: std::time::Duration = std::time::Duration::from_secs(1);
    static RECENT: std::sync::Mutex<Option<(std::time::Instant, Networks)>> =
        std::sync::Mutex::new(None);
    let mut recent = RECENT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((read, networks)) = &*recent
        && read.elapsed() < FRESH_FOR
    {
        return Some(std::sync::Arc::clone(networks));
    }
    let networks: Networks = host_networks()?.into();
    *recent = Some((std::time::Instant::now(), std::sync::Arc::clone(&networks)));
    Some(networks)
}

/// Reads a stable, bounded snapshot. Any record that cannot be represented
/// within the public bounds fails the whole operation instead of returning a
/// silently truncated or partial view.
pub(crate) fn snapshot_network_interfaces(
    grant: &EffectiveNetworkGrant,
) -> Result<Vec<NetworkInterfaceAddress>, NetworkTransportError> {
    snapshot_network_interfaces_with(grant, if_addrs::get_if_addrs)
}

fn snapshot_network_interfaces_with(
    grant: &EffectiveNetworkGrant,
    enumerate: impl FnOnce() -> std::io::Result<Vec<if_addrs::Interface>>,
) -> Result<Vec<NetworkInterfaceAddress>, NetworkTransportError> {
    grant
        .authorize_interface_inspection()
        .map_err(NetworkTransportError::from)?;
    let interfaces = enumerate().map_err(|_| NetworkTransportError::Io)?;
    if interfaces.len() > MAX_NETWORK_INTERFACE_RECORDS {
        return Err(NetworkTransportError::BufferLimitExceeded);
    }

    let mut snapshot = Vec::with_capacity(interfaces.len());
    for interface in interfaces {
        if interface.name.is_empty()
            || interface.name.len() > MAX_NETWORK_INTERFACE_NAME_BYTES
            || interface.name.contains('\0')
        {
            return Err(NetworkTransportError::BufferLimitExceeded);
        }

        let status = match interface.oper_status {
            if_addrs::IfOperStatus::Up => NetworkInterfaceStatus::Up,
            if_addrs::IfOperStatus::Down => NetworkInterfaceStatus::Down,
            if_addrs::IfOperStatus::Testing => NetworkInterfaceStatus::Testing,
            if_addrs::IfOperStatus::Unknown => NetworkInterfaceStatus::Unknown,
            if_addrs::IfOperStatus::Dormant => NetworkInterfaceStatus::Dormant,
            if_addrs::IfOperStatus::NotPresent => NetworkInterfaceStatus::NotPresent,
            if_addrs::IfOperStatus::LowerLayerDown => NetworkInterfaceStatus::LowerLayerDown,
        };
        let address = interface.addr.ip();
        let prefix_length = match &interface.addr {
            if_addrs::IfAddr::V4(address) => address.prefixlen,
            if_addrs::IfAddr::V6(address) => address.prefixlen,
        };
        let scope_id = match address {
            IpAddr::V6(address) if address.is_unicast_link_local() => interface.index,
            _ => None,
        };
        let is_loopback = interface.is_loopback();
        let is_point_to_point = interface.is_p2p;
        snapshot.push(NetworkInterfaceAddress {
            name: interface.name,
            index: interface.index,
            operational_status: status,
            is_loopback,
            is_point_to_point,
            address,
            prefix_length,
            scope_id,
        });
    }

    snapshot.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.address.cmp(&right.address))
            .then_with(|| left.prefix_length.cmp(&right.prefix_length))
            .then_with(|| left.index.cmp(&right.index))
    });
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mapped_address_is_checked_as_the_ipv4_address_it_reaches() {
        assert!(is_broadcast_destination(
            "::ffff:255.255.255.255".parse().unwrap()
        ));
        let networks = || Some(vec![(std::net::Ipv4Addr::new(192, 168, 1, 7), 24)].into());
        assert_eq!(
            broadcast_destination("::ffff:192.168.1.255".parse().unwrap(), networks),
            Some(true)
        );
        assert_eq!(
            broadcast_destination("ff02::1".parse().unwrap(), networks),
            Some(false)
        );
    }

    #[test]
    fn unreadable_interfaces_leave_the_answer_open() {
        let answer = |address: &str| broadcast_destination(address.parse().unwrap(), || None);
        assert_eq!(answer("192.168.1.255"), None);
        assert_eq!(answer("192.168.1.8"), Some(false));
    }

    #[test]
    fn a_networks_broadcast_address_is_told_apart_from_its_hosts() {
        let networks = [
            ("192.168.1.20".parse().unwrap(), 24),
            ("10.4.0.9".parse().unwrap(), 14),
            ("172.16.0.1".parse().unwrap(), 31),
            ("203.0.113.7".parse().unwrap(), 32),
        ];
        let broadcast = |text: &str| is_directed_broadcast(text.parse().unwrap(), &networks);
        assert!(broadcast("192.168.1.255"));
        assert!(broadcast("10.7.255.255"));
        assert!(!broadcast("192.168.1.254"));
        assert!(!broadcast("192.168.2.255"));
        assert!(!broadcast("10.4.255.255"));
        assert!(!broadcast("172.16.0.1"));
        assert!(!broadcast("203.0.113.7"));
    }

    fn grant(inspect_interfaces: bool) -> EffectiveNetworkGrant {
        EffectiveNetworkGrant::from_verified_network_scopes(
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
            inspect_interfaces,
        )
        .unwrap()
    }

    #[test]
    fn host_snapshot_is_bounded_normalized_and_deterministically_sorted() {
        let snapshot = snapshot_network_interfaces(&grant(true)).expect("host interface snapshot");
        assert!(!snapshot.is_empty());
        assert!(snapshot.len() <= MAX_NETWORK_INTERFACE_RECORDS);
        assert!(snapshot.iter().all(|record| {
            !record.name.is_empty()
                && record.name.len() <= MAX_NETWORK_INTERFACE_NAME_BYTES
                && record.name.as_bytes().iter().all(|byte| *byte != 0)
                && record.prefix_length
                    <= if record.address.is_ipv4() { 32 } else { 128 }
                && (record.scope_id.is_none()
                    || (matches!(record.address, IpAddr::V6(address) if address.is_unicast_link_local())
                        && record.scope_id == record.index))
        }));
        assert!(snapshot.windows(2).all(|pair| {
            pair[0]
                .name
                .cmp(&pair[1].name)
                .then_with(|| pair[0].address.cmp(&pair[1].address))
                .then_with(|| pair[0].prefix_length.cmp(&pair[1].prefix_length))
                .then_with(|| pair[0].index.cmp(&pair[1].index))
                .is_le()
        }));
        assert!(
            snapshot
                .iter()
                .all(|record| !record.operational_status.as_str().is_empty())
        );
    }

    #[test]
    fn missing_inspection_authority_denies_before_interface_enumeration() {
        let mut enumerated = false;
        let result = snapshot_network_interfaces_with(&grant(false), || {
            enumerated = true;
            Err(std::io::Error::other("enumeration must not run"))
        });
        assert_eq!(result, Err(NetworkTransportError::PermissionDenied));
        assert!(!enumerated);
    }
}
