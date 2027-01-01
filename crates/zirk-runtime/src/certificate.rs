//! The dates of an X.509 certificate. rustls checks the certificates of the
//! others; a server reads its own here, to warn before its clients refuse it.

use tokio_rustls::rustls::pki_types::{CertificateDer, pem::PemObject};

const SEQUENCE: u8 = 0x30;
const VERSION: u8 = 0xa0;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;

/// When the first certificate of a DER value or a PEM file starts and stops
/// being valid, in Unix seconds.
pub(crate) fn validity(file: &[u8]) -> Option<(i64, i64)> {
    let from_pem;
    let der = if crate::network_transport::is_pem(file) {
        from_pem = CertificateDer::from_pem_slice(file).ok()?;
        from_pem.as_ref()
    } else {
        file
    };
    let (certificate, _) = expect(der, SEQUENCE)?;
    let (mut fields, _) = expect(certificate, SEQUENCE)?;
    if fields.first() == Some(&VERSION) {
        (_, _, fields) = element(fields)?;
    }
    // The serial number, the signature algorithm, and the issuer.
    for _ in 0..3 {
        (_, _, fields) = element(fields)?;
    }
    let (dates, _) = expect(fields, SEQUENCE)?;
    let (from, dates) = time(dates)?;
    let (until, _) = time(dates)?;
    Some((from, until))
}

/// The tag and the content of the first DER element, and what follows it.
fn element(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, input) = input.split_first()?;
    let (&first, mut input) = input.split_first()?;
    let mut length = usize::from(first);
    if first >= 0x80 {
        let size = usize::from(first & 0x7f);
        if !(1..=4).contains(&size) {
            return None;
        }
        let (digits, rest) = input.split_at_checked(size)?;
        length = (digits.iter()).fold(0, |length, digit| length << 8 | usize::from(*digit));
        input = rest;
    }
    let (content, rest) = input.split_at_checked(length)?;
    Some((tag, content, rest))
}

fn expect(input: &[u8], expected: u8) -> Option<(&[u8], &[u8])> {
    let (tag, content, rest) = element(input)?;
    (tag == expected).then_some((content, rest))
}

/// A time as RFC 5280 writes it: in UTC, with seconds and without fractions.
fn time(input: &[u8]) -> Option<(i64, &[u8])> {
    let (tag, text, rest) = element(input)?;
    let digits = text.strip_suffix(b"Z")?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let number = |digits: &[u8]| (digits.iter()).fold(0, |n, d| n * 10 + i64::from(d - b'0'));
    let (year, digits) = match (tag, digits.len()) {
        (UTC_TIME, 12) => {
            let year = number(&digits[..2]);
            (if year < 50 { 2000 } else { 1900 } + year, &digits[2..])
        }
        (GENERALIZED_TIME, 14) => (number(&digits[..4]), &digits[4..]),
        _ => return None,
    };
    let part = |index: usize| number(&digits[index * 2..index * 2 + 2]);
    let (month, day) = (part(0), part(1));
    let (hour, minute, second) = (part(2), part(3), part(4));
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let seconds = days(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second;
    Some((seconds, rest))
}

/// Days from 1970-01-01, counting years from March so that the leap day is last.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    year * 365 + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400) + of_year
        - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    const CERTIFICATE: &[u8] = include_bytes!("../testdata/tls-loopback-cert.der");

    #[test]
    fn the_dates_of_a_certificate_are_read() {
        let (from, until) = validity(CERTIFICATE).unwrap();
        assert_eq!((from, until), (1_792_063_580, 2_656_063_580));
    }

    #[test]
    fn times_are_read_in_both_forms() {
        let read = |tag: u8, text: &str| {
            let mut der = vec![tag, text.len() as u8];
            der.extend_from_slice(text.as_bytes());
            time(&der).map(|(seconds, _)| seconds)
        };
        for (tag, text, expected) in [
            (UTC_TIME, "700101000000Z", Some(0)),
            (UTC_TIME, "691231235959Z", Some(-1)),
            (UTC_TIME, "000229120000Z", Some(951_825_600)),
            (UTC_TIME, "491231235959Z", Some(2_524_607_999)),
            (GENERALIZED_TIME, "20500101000000Z", Some(2_524_608_000)),
            (GENERALIZED_TIME, "99991231235959Z", Some(253_402_300_799)),
            (GENERALIZED_TIME, "500101000000Z", None),
            (UTC_TIME, "701301000000Z", None),
            (UTC_TIME, "700101000000", None),
            (UTC_TIME, "7001010000-1Z", None),
        ] {
            assert_eq!(read(tag, text), expected, "{text}");
        }
    }

    #[test]
    fn a_damaged_certificate_has_no_dates() {
        for end in 0..CERTIFICATE.len() {
            assert_eq!(validity(&CERTIFICATE[..end]), None, "{end}");
        }
        for file in [
            &b"-----BEGIN CERTIFICATE-----\n"[..],
            &[0x30, 0x84, 255, 255, 255, 255],
        ] {
            assert_eq!(validity(file), None);
        }
    }
}
