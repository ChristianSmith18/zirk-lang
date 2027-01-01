//! The cookie-date algorithm of RFC 6265, section 5.1.1.
//!
//! It accepts the HTTP date forms and the older hyphenated ones that servers
//! still send. A date it cannot read would leave a session cookie behind.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

pub(super) fn parse_cookie_date(value: &str) -> Option<SystemTime> {
    let (mut time, mut day, mut month, mut year) = (None, None, None, None);
    for token in value.as_bytes().split(|byte| is_delimiter(*byte)) {
        if token.is_empty() {
            continue;
        }
        if time.is_none()
            && let Some(parsed) = parse_time(token)
        {
            time = Some(parsed);
        } else if day.is_none()
            && let Some(parsed) = leading_number(token, 1, 2)
        {
            day = Some(parsed);
        } else if month.is_none()
            && let Some(parsed) = parse_month(token)
        {
            month = Some(parsed);
        } else if year.is_none()
            && let Some(parsed) = leading_number(token, 2, 4)
        {
            year = Some(parsed);
        }
    }
    let (hour, minute, second) = time?;
    let (day, month) = (day?, month?);
    let year = match year? {
        short @ 70..=99 => short + 1900,
        short @ 0..=69 => short + 2000,
        full => full,
    };
    if year < 1601
        || !(1..=days_in_month(year, month)).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let seconds =
        days_since_epoch(year, month, day) * 86_400 + i64::from(hour * 3600 + minute * 60 + second);
    let distance = Duration::from_secs(seconds.unsigned_abs());
    if seconds < 0 {
        // A date the clock cannot represent is still in the past.
        Some(UNIX_EPOCH.checked_sub(distance).unwrap_or(UNIX_EPOCH))
    } else {
        UNIX_EPOCH.checked_add(distance)
    }
}

fn is_delimiter(byte: u8) -> bool {
    matches!(byte, 0x09 | 0x20..=0x2f | 0x3b..=0x40 | 0x5b..=0x60 | 0x7b..=0x7e)
}

/// A number of `minimum` to `maximum` digits at the start of the token, which
/// may be followed by anything but another digit.
fn leading_number(token: &[u8], minimum: usize, maximum: usize) -> Option<u32> {
    let digits = token
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    (minimum..=maximum).contains(&digits).then(|| {
        token[..digits]
            .iter()
            .fold(0, |number, digit| number * 10 + u32::from(digit - b'0'))
    })
}

fn parse_time(token: &[u8]) -> Option<(u32, u32, u32)> {
    let mut fields = token.splitn(3, |byte| *byte == b':');
    let exact = |field: &[u8]| {
        field
            .iter()
            .all(u8::is_ascii_digit)
            .then(|| leading_number(field, 1, 2))
            .flatten()
    };
    let hour = exact(fields.next()?)?;
    let minute = exact(fields.next()?)?;
    let second = leading_number(fields.next()?, 1, 2)?;
    Some((hour, minute, second))
}

fn parse_month(token: &[u8]) -> Option<u32> {
    let name = token.get(..3)?;
    MONTHS
        .iter()
        .position(|month| name.eq_ignore_ascii_case(month.as_bytes()))
        .map(|index| index as u32 + 1)
}

fn is_leap(year: u32) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 => 28 + u32::from(is_leap(year)),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn days_since_epoch(year: u32, month: u32, day: u32) -> i64 {
    let before = |year: u32| {
        let years = i64::from(year) - 1;
        years * 365 + years / 4 - years / 100 + years / 400
    };
    let in_year: u32 = (1..month).map(|month| days_in_month(year, month)).sum();
    before(year) - before(1970) + i64::from(in_year + day - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_common_date_form_names_the_same_instant() {
        for text in [
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "Sun, 06-Nov-1994 08:49:37 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
            "06 nov 1994 8:49:37",
        ] {
            assert_eq!(
                parse_cookie_date(text),
                Some(UNIX_EPOCH + Duration::from_secs(784_111_777)),
                "{text}"
            );
        }
    }

    #[test]
    fn dates_agree_with_the_http_date_library() {
        for seconds in [
            0,
            951_782_400,
            951_868_799,
            1_709_251_199,
            4_107_542_400,
            32_503_680_000,
        ] {
            let time = UNIX_EPOCH + Duration::from_secs(seconds);
            assert_eq!(
                parse_cookie_date(&httpdate::fmt_http_date(time)),
                Some(time)
            );
        }
        assert!(parse_cookie_date("Mon, 01-Jan-1601 00:00:00 GMT").unwrap() <= UNIX_EPOCH);
    }

    #[test]
    fn incomplete_and_impossible_dates_are_ignored() {
        for text in [
            "",
            "Thu, 01-Jan-1970",
            "00:00:00 01 1970",
            "Mon, 30-Feb-2026 00:00:00 GMT",
            "Mon, 01-Jan-1600 00:00:00 GMT",
            "Mon, 01-Jan-2026 24:00:00 GMT",
            "Mon, 01-Jan-2026 00:00:000 GMT",
        ] {
            assert_eq!(parse_cookie_date(text), None, "{text}");
        }
    }
}
