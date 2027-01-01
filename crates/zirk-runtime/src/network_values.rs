//! Parsing and classification behind the `std.net::address` values. Nothing
//! here performs DNS or touches a socket.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use icu_properties::CodePointMapData;
use icu_properties::props::GeneralCategory;
use zirk_runtime_core::network_policy::{is_public_address, is_valid_interface_name};

/// Order of the Zirk `AddressClass` variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressClass {
    Global,
    Private,
    Shared,
    Loopback,
    LinkLocal,
    Multicast,
    Broadcast,
    Unspecified,
    Documentation,
    Benchmarking,
    Reserved,
}

fn v4_prefix(address: Ipv4Addr, network: [u8; 4], length: u32) -> bool {
    let mask = u32::MAX << (32 - length);
    u32::from(address) & mask == u32::from(Ipv4Addr::from(network))
}

fn v6_prefix(address: Ipv6Addr, network: Ipv6Addr, length: u32) -> bool {
    let mask = u128::MAX << (128 - length);
    u128::from(address) & mask == u128::from(network)
}

fn classify_v4(address: Ipv4Addr) -> AddressClass {
    if address.is_unspecified() {
        AddressClass::Unspecified
    } else if address.is_loopback() {
        AddressClass::Loopback
    } else if address.is_link_local() {
        AddressClass::LinkLocal
    } else if address.is_private() {
        AddressClass::Private
    } else if v4_prefix(address, [100, 64, 0, 0], 10) {
        AddressClass::Shared
    } else if address.is_multicast() {
        AddressClass::Multicast
    } else if address.is_broadcast() {
        AddressClass::Broadcast
    } else if address.is_documentation() {
        AddressClass::Documentation
    } else if v4_prefix(address, [198, 18, 0, 0], 15) {
        AddressClass::Benchmarking
    } else if is_public_address(IpAddr::V4(address)) {
        AddressClass::Global
    } else {
        AddressClass::Reserved
    }
}

pub fn classify(address: IpAddr) -> AddressClass {
    let address = match address {
        IpAddr::V4(address) => return classify_v4(address),
        IpAddr::V6(address) => address,
    };
    if let Some(mapped) = address.to_ipv4_mapped() {
        return classify_v4(mapped);
    }
    let segments = address.segments();
    if address.is_unspecified() {
        AddressClass::Unspecified
    } else if address.is_loopback() {
        AddressClass::Loopback
    } else if address.is_multicast() {
        AddressClass::Multicast
    } else if segments[0] & 0xffc0 == 0xfe80 {
        AddressClass::LinkLocal
    } else if segments[0] & 0xfe00 == 0xfc00 {
        AddressClass::Private
    } else if v6_prefix(address, Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32)
        || v6_prefix(address, Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20)
    {
        AddressClass::Documentation
    } else if v6_prefix(address, Ipv6Addr::new(0x2001, 2, 0, 0, 0, 0, 0, 0), 48) {
        AddressClass::Benchmarking
    } else if is_public_address(IpAddr::V6(address)) {
        AddressClass::Global
    } else {
        AddressClass::Reserved
    }
}

/// Code points IDNA2008 allows beyond letters, marks and decimal digits
/// (RFC 5892, exceptions and contextual characters), plus the ASCII hyphen.
const IDNA2008_EXCEPTIONS: &[char] = &[
    '-', '\u{00b7}', '\u{0375}', '\u{05f3}', '\u{05f4}', '\u{06fd}', '\u{06fe}', '\u{0f0b}',
    '\u{200c}', '\u{200d}', '\u{3007}', '\u{30fb}',
];

/// A letter without case or in lower case, a mark or a decimal digit. The
/// tables are those of `idna`: a pattern would bring the whole engine of
/// regular expressions into every program that opens a connection.
fn idna2008_character(character: char) -> bool {
    matches!(
        CodePointMapData::<GeneralCategory>::new().get(character),
        GeneralCategory::LowercaseLetter
            | GeneralCategory::OtherLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::DecimalNumber
    )
}

fn idna2008_label(label: &str) -> bool {
    label
        .chars()
        .all(|character| IDNA2008_EXCEPTIONS.contains(&character) || idna2008_character(character))
}

/// The ASCII form of a host name under IDNA2008, without a trailing dot.
/// Compatibility mapping (case folding, width) is applied first; symbols that
/// IDNA2008 disallows are rejected.
pub fn host_name_to_ascii(input: &str) -> Option<String> {
    let input = input.strip_suffix('.').unwrap_or(input);
    if input.is_empty() || input.len() > 1024 {
        return None;
    }
    let ascii = idna::domain_to_ascii_strict(input).ok()?;
    let (unicode, result) = idna::domain_to_unicode(&ascii);
    result.ok()?;
    let labels_are_valid = unicode
        .split('.')
        .all(|label| !label.is_empty() && idna2008_label(label));
    // A name whose last label is a number is an address spelling, not a name.
    let numeric = ascii
        .rsplit('.')
        .next()
        .is_some_and(|label| label.bytes().all(|byte| byte.is_ascii_digit()));
    (labels_are_valid && !numeric && ascii.len() <= 253).then_some(ascii)
}

pub fn host_name_to_unicode(ascii: &str) -> String {
    idna::domain_to_unicode(ascii).0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefixError {
    Invalid,
    HostBitsSet,
}

/// An address and the number of leading bits that identify the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prefix {
    pub address: IpAddr,
    pub length: u8,
}

fn mask_bits(address: IpAddr) -> (u128, u32) {
    match address {
        IpAddr::V4(address) => (u128::from(u32::from(address)), 32),
        IpAddr::V6(address) => (u128::from(address), 128),
    }
}

fn host_mask(width: u32, length: u32) -> u128 {
    match width - length {
        0 => 0,
        bits => u128::MAX >> (128 - bits),
    }
}

impl Prefix {
    pub fn parse(input: &str) -> Result<Self, PrefixError> {
        let (address, length) = input.split_once('/').ok_or(PrefixError::Invalid)?;
        let address: IpAddr = address.parse().map_err(|_| PrefixError::Invalid)?;
        if length.is_empty()
            || length.len() > 3
            || !length.bytes().all(|byte| byte.is_ascii_digit())
            || (length.len() > 1 && length.starts_with('0'))
        {
            return Err(PrefixError::Invalid);
        }
        let length: u32 = length.parse().map_err(|_| PrefixError::Invalid)?;
        let (bits, width) = mask_bits(address);
        if length > width {
            return Err(PrefixError::Invalid);
        }
        if bits & host_mask(width, length) != 0 {
            return Err(PrefixError::HostBitsSet);
        }
        Ok(Self {
            address,
            length: length as u8,
        })
    }

    pub fn contains(&self, candidate: IpAddr) -> bool {
        if candidate.is_ipv4() != self.address.is_ipv4() {
            return false;
        }
        let (network, width) = mask_bits(self.address);
        let (candidate, _) = mask_bits(candidate);
        (network ^ candidate) & !host_mask(width, u32::from(self.length)) == 0
    }

    pub fn text(&self) -> String {
        format!("{}/{}", self.address, self.length)
    }
}

/// Splits `address%interface`. Only link-scoped IPv6 addresses carry one.
pub fn parse_scoped(input: &str) -> Option<(Ipv6Addr, &str)> {
    let (address, interface) = input.split_once('%')?;
    let address: Ipv6Addr = address.parse().ok()?;
    let segments = address.segments();
    let link_local = segments[0] & 0xffc0 == 0xfe80;
    let link_multicast = segments[0] & 0xff0f == 0xff02;
    ((link_local || link_multicast) && is_valid_interface_name(interface))
        .then_some((address, interface))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_name_has_the_characters_of_the_pattern() {
        let pattern = regex::Regex::new(r"^[\p{Ll}\p{Lo}\p{Lm}\p{Mn}\p{Mc}\p{Nd}]$").unwrap();
        // Given a meaning by a version of Unicode that `regex` does not have.
        let unassigned = regex::Regex::new(r"^\p{Cn}$").unwrap();
        let mut buffer = [0; 4];
        for character in '\0'..=char::MAX {
            let text = character.encode_utf8(&mut buffer);
            assert!(
                idna2008_character(character) == pattern.is_match(text)
                    || unassigned.is_match(text),
                "{character:?}"
            );
        }
    }

    #[test]
    fn prefixes_contain_only_their_family() {
        let prefix = Prefix::parse("10.0.0.0/8").unwrap();
        assert!(prefix.contains("10.2.3.4".parse().unwrap()));
        assert!(!prefix.contains("11.0.0.1".parse().unwrap()));
        assert!(!prefix.contains("::ffff:10.2.3.4".parse().unwrap()));
        assert!(
            !Prefix::parse("::/0")
                .unwrap()
                .contains("10.0.0.1".parse().unwrap())
        );
        assert!(
            Prefix::parse("0.0.0.0/0")
                .unwrap()
                .contains("255.1.2.3".parse().unwrap())
        );
        assert!(
            Prefix::parse("::1/128")
                .unwrap()
                .contains("::1".parse().unwrap())
        );
    }

    #[test]
    fn prefixes_reject_host_bits_and_bad_lengths() {
        assert_eq!(Prefix::parse("10.0.0.1/8"), Err(PrefixError::HostBitsSet));
        assert_eq!(
            Prefix::parse("2001:db8::1/64"),
            Err(PrefixError::HostBitsSet)
        );
        for input in [
            "10.0.0.0",
            "10.0.0.0/33",
            "::/129",
            "10.0.0.0/08",
            "10.0.0.0/+8",
            "x/8",
        ] {
            assert_eq!(Prefix::parse(input), Err(PrefixError::Invalid), "{input}");
        }
    }

    #[test]
    fn host_names_follow_idna2008() {
        assert_eq!(
            host_name_to_ascii("Exämple.COM.").as_deref(),
            Some("xn--exmple-cua.com")
        );
        assert_eq!(host_name_to_unicode("xn--exmple-cua.com"), "exämple.com");
        assert_eq!(
            host_name_to_ascii("faß.de").as_deref(),
            Some("xn--fa-hia.de")
        );
        for input in [
            "",
            ".",
            "a..b",
            "-a.com",
            "a_b.com",
            "a b.com",
            "☃.net",
            "xn--n3h.net",
            "127.0.0.1",
            "a.123",
            "fe80::1",
            "a%en0",
        ] {
            assert_eq!(host_name_to_ascii(input), None, "{input}");
        }
        assert_eq!(host_name_to_ascii(&"a".repeat(64)), None);
    }

    #[test]
    fn addresses_are_classified() {
        for (text, class) in [
            ("8.8.8.8", AddressClass::Global),
            ("10.0.0.1", AddressClass::Private),
            ("100.64.0.1", AddressClass::Shared),
            ("127.0.0.1", AddressClass::Loopback),
            ("169.254.1.1", AddressClass::LinkLocal),
            ("224.0.0.1", AddressClass::Multicast),
            ("255.255.255.255", AddressClass::Broadcast),
            ("0.0.0.0", AddressClass::Unspecified),
            ("192.0.2.1", AddressClass::Documentation),
            ("198.18.0.1", AddressClass::Benchmarking),
            ("240.0.0.1", AddressClass::Reserved),
            ("::1", AddressClass::Loopback),
            ("fe80::1", AddressClass::LinkLocal),
            ("fd00::1", AddressClass::Private),
            ("2001:db8::1", AddressClass::Documentation),
            ("::ffff:10.0.0.1", AddressClass::Private),
            ("2606:4700::1111", AddressClass::Global),
        ] {
            assert_eq!(classify(text.parse().unwrap()), class, "{text}");
        }
    }

    #[test]
    fn scoped_addresses_need_a_link_scope() {
        assert!(parse_scoped("fe80::1%en0").is_some());
        for input in [
            "fe80::1",
            "::1%en0",
            "fe80::1%",
            "fe80::1%a/b",
            "10.0.0.1%en0",
        ] {
            assert!(parse_scoped(input).is_none(), "{input}");
        }
    }
}
