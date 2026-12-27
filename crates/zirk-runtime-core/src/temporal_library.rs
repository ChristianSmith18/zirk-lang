//! `std.time` operations shared by the native runtime and the interpreter:
//! pattern parsing, calendar composition, and zoned calendar changes.

use crate::temporal::{
    add_period_datetime, add_period_days, civil_from_days, date_is_valid, datetime_pack,
    days_from_civil, time_is_valid, time_nanos,
};
use crate::zoned_temporal::{
    DstPolicy, GapPolicy, OverlapPolicy, Period, TemporalError, TimeZone, ZonedDateTime,
};

/// Which civil value a pattern is parsed into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CivilKind {
    Date,
    Time,
    DateTime,
}

const TOKENS: [&str; 7] = ["YYYY", "SSS", "MM", "DD", "HH", "mm", "ss"];

/// Parses `text` with the symbols `format` uses. The whole input must match,
/// every component the type needs must be present, and a repeated symbol must
/// read the same value. The result is the value's runtime representation: days
/// for a date, nanoseconds for a time, and the packed form for both.
pub fn parse_pattern(text: &str, pattern: &str, kind: CivilKind) -> Option<i128> {
    // Indexed like `TOKENS`.
    let mut fields: [Option<i64>; 7] = [None; 7];
    let mut input = text;
    let mut rest = pattern;
    while !rest.is_empty() {
        let Some(index) = TOKENS.iter().position(|token| rest.starts_with(token)) else {
            let literal = rest.chars().next()?;
            input = input.strip_prefix(literal)?;
            rest = &rest[literal.len_utf8()..];
            continue;
        };
        rest = &rest[TOKENS[index].len()..];
        let value = if TOKENS[index] == "YYYY" {
            // Years outside 0000..=9999 are wider, so the year takes every
            // digit unless the next symbol is also numeric.
            let fixed = TOKENS.iter().any(|token| rest.starts_with(token))
                || rest.starts_with(|c: char| c.is_ascii_digit());
            let sign = input.starts_with('-');
            let body = &input[usize::from(sign)..];
            let available = body.bytes().take_while(u8::is_ascii_digit).count();
            let minimum = if sign { 3 } else { 4 };
            let width = if fixed { minimum } else { available };
            if width < minimum || width > available || width > 10 {
                return None;
            }
            let magnitude: i64 = body[..width].parse().ok()?;
            input = &body[width..];
            if sign { -magnitude } else { magnitude }
        } else {
            let width = if TOKENS[index] == "SSS" { 3 } else { 2 };
            let digits = input.get(..width)?;
            if !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            input = &input[width..];
            digits.parse().ok()?
        };
        if fields[index].replace(value).is_some_and(|old| old != value) {
            return None;
        }
    }
    if !input.is_empty() {
        return None;
    }
    let [year, millis, month, day, hour, minute, second] = fields;
    let days = || {
        let year = i32::try_from(year?).ok()?;
        let (month, day) = (month? as i32, day? as i32);
        date_is_valid(year, month, day).then(|| days_from_civil(year, month, day))
    };
    let nanos = || {
        let hour = hour? as i32;
        let minute = minute? as i32;
        let second = second.unwrap_or(0) as i32;
        let nanos = millis.unwrap_or(0) * 1_000_000;
        time_is_valid(hour, minute, second, nanos).then(|| time_nanos(hour, minute, second, nanos))
    };
    let has_date = year.is_some() || month.is_some() || day.is_some();
    let has_time = hour.is_some() || minute.is_some() || second.is_some() || millis.is_some();
    match kind {
        CivilKind::Date if !has_time => days().map(i128::from),
        CivilKind::Time if !has_date => nanos().map(i128::from),
        CivilKind::DateTime => Some(datetime_pack(days()?, nanos()?)),
        _ => None,
    }
}

/// `period + other`, or `period - other`, component by component.
pub fn period_combine(period: i128, other: i128, subtract: bool) -> Option<i128> {
    let (period, other) = (Period::decode(period), Period::decode(other));
    let result = if subtract {
        period.checked_sub(other)
    } else {
        period.checked_add(other)
    };
    result.ok().map(Period::encode)
}

/// `period * factor`, component by component.
pub fn period_scale(period: i128, factor: i64) -> Option<i128> {
    let mut parts = Period::decode(period).parts();
    for part in &mut parts {
        *part = i32::try_from(i64::from(*part).checked_mul(factor)?).ok()?;
    }
    let [years, months, weeks, days] = parts;
    Some(Period::new(years, months, weeks, days).encode())
}

/// The string a typed `std.time` value stands for. `table` is 0 for
/// `CalendarUnit`, 1 for `Overlap`, and 2 for `Gap`; `index` is the variant.
pub fn temporal_name(table: i32, index: i32) -> &'static str {
    let names: &[&str] = match table {
        0 => &["year", "month", "week", "day", "hour", "minute", "second"],
        1 => &["reject", "earlier", "later"],
        _ => &["reject", "forward", "backward"],
    };
    usize::try_from(index)
        .ok()
        .and_then(|index| names.get(index))
        .copied()
        .unwrap_or("")
}

/// `days + period`, or `None` when applying the years and months would clamp
/// the day of the month, or the result is out of range.
pub fn add_period_days_strict(days: i64, period: i128) -> Option<i64> {
    let parts = Period::decode(period).parts();
    let moved = add_period_days(days, [parts[0], parts[1], 0, 0], false)?;
    if civil_from_days(moved).2 != civil_from_days(days).2 {
        return None;
    }
    add_period_days(days, parts, false)
}

/// The policy pair named by the strings the language accepts.
pub fn dst_policy(overlap: &str, gap: &str) -> Result<DstPolicy, TemporalError> {
    let overlap = match overlap {
        "reject" => OverlapPolicy::Reject,
        "earlier" => OverlapPolicy::EarlierInstant,
        "later" => OverlapPolicy::LaterInstant,
        _ => return Err(TemporalError::InvalidDstPolicy),
    };
    let gap = match gap {
        "reject" => GapPolicy::Reject,
        "forward" => GapPolicy::ShiftForwardByGap,
        "backward" => GapPolicy::ShiftBackwardByGap,
        _ => return Err(TemporalError::InvalidDstPolicy),
    };
    Ok(DstPolicy { overlap, gap })
}

/// The exact time `period` takes from the local time `start` in `zone`.
pub fn period_duration(
    start: i128,
    period: i128,
    zone: &str,
    overlap: &str,
    gap: &str,
) -> Result<i64, TemporalError> {
    let policy = dst_policy(overlap, gap)?;
    let zone = TimeZone::parse_identifier(zone)?;
    let end = add_period_datetime(start, Period::decode(period).parts(), false)
        .ok_or(TemporalError::OutOfRange)?;
    let instant = |local| {
        ZonedDateTime::from_packed_local_datetime(local, zone, policy)
            .map(|value| value.instant().unix_nanoseconds())
    };
    i64::try_from(instant(end)? - instant(start)?).map_err(|_| TemporalError::OutOfRange)
}

/// Replaces part of a zoned value's local fields, or moves them by a
/// `Period`, and resolves the result in the same zone. `operation` is 0 to
/// replace the date (`operand` is a day count), 1 to replace the time
/// (nanoseconds), 2 to add a period, and 3 to subtract one.
pub fn zoned_change(
    value: &str,
    operation: i32,
    operand: i128,
    overlap: &str,
    gap: &str,
) -> Result<ZonedDateTime, TemporalError> {
    let policy = dst_policy(overlap, gap)?;
    let value = ZonedDateTime::parse_runtime_value(value)?;
    let local = value.local_datetime_unix_nanoseconds()?;
    let days = crate::temporal::datetime_days_checked(local).ok_or(TemporalError::OutOfRange)?;
    let nanos = crate::temporal::datetime_nanos(local);
    let operand_i64 = || i64::try_from(operand).map_err(|_| TemporalError::OutOfRange);
    let local = match operation {
        0 => datetime_pack(operand_i64()?, nanos),
        1 => datetime_pack(days, operand_i64()?),
        _ => add_period_datetime(local, Period::decode(operand).parts(), operation == 3)
            .ok_or(TemporalError::OutOfRange)?,
    };
    ZonedDateTime::from_packed_local_datetime(local, value.zone(), policy)
}

/// Localized rendering of a zoned value, with its zone name.
pub fn zoned_format_locale(
    value: &str,
    locale: &str,
    style: &str,
) -> Result<String, crate::locale::LocaleError> {
    let style = crate::locale::parse_style(style)?;
    let value = ZonedDateTime::parse_runtime_value(value)
        .map_err(|_| crate::locale::LocaleError::InvalidTemporalValue)?;
    crate::locale::format_zoned_datetime(
        value.instant().unix_nanoseconds(),
        &value.zone().canonical_identifier(),
        locale,
        style,
    )
}

/// The identifier of the host's zone, or `None` when the host names none that
/// the bundled rules know. UTC is never assumed. `TZ` wins over the system
/// configuration, as it does for local civil time.
pub fn system_zone_identifier(
    tz: Option<&str>,
    localtime_link: Option<&str>,
    timezone_file: Option<&str>,
) -> Option<String> {
    let name = match tz {
        Some(tz) => Some(tz.strip_prefix(':').unwrap_or(tz)),
        None => localtime_link
            .and_then(|link| link.split_once("zoneinfo/").map(|(_, name)| name))
            .or_else(|| timezone_file.map(str::trim)),
    }?;
    let name = name.split_once("zoneinfo/").map_or(name, |(_, name)| name);
    TimeZone::parse_identifier(name)
        .ok()
        .map(TimeZone::canonical_identifier)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_require_the_whole_input_and_consistent_fields() {
        let date = |text, pattern| parse_pattern(text, pattern, CivilKind::Date);
        let august = i128::from(days_from_civil(2026, 8, 15));
        assert_eq!(date("15/08/2026", "DD/MM/YYYY"), Some(august));
        assert_eq!(date("20260815", "YYYYMMDD"), Some(august));
        assert_eq!(date("15/08/2026 15", "DD/MM/YYYY DD"), Some(august));
        for (text, pattern) in [
            ("15/08", "DD/MM"),
            ("15/08/2026x", "DD/MM/YYYY"),
            ("15/08/2026 16", "DD/MM/YYYY DD"),
            ("31/02/2026", "DD/MM/YYYY"),
            ("15-08-2026", "DD/MM/YYYY"),
            ("15/8/2026", "DD/MM/YYYY"),
            ("15/08/2026 10", "DD/MM/YYYY HH"),
            ("é5/08/2026", "DD/MM/YYYY"),
        ] {
            assert_eq!(date(text, pattern), None, "{text} {pattern}");
        }
        assert_eq!(
            parse_pattern("07:05:09.250", "HH:mm:ss.SSS", CivilKind::Time),
            Some(i128::from(time_nanos(7, 5, 9, 250_000_000)))
        );
        assert_eq!(parse_pattern("07", "HH", CivilKind::Time), None);
    }

    #[test]
    fn a_host_without_a_valid_zone_is_not_assumed_to_be_utc() {
        let link = Some("/var/db/timezone/zoneinfo/America/Santiago");
        assert_eq!(
            system_zone_identifier(None, link, None).as_deref(),
            Some("America/Santiago")
        );
        assert_eq!(
            system_zone_identifier(None, None, Some("Europe/Paris\n")).as_deref(),
            Some("Europe/Paris")
        );
        assert_eq!(system_zone_identifier(None, None, None), None);
        assert_eq!(system_zone_identifier(Some(""), link, None), None);
        assert_eq!(system_zone_identifier(Some("Mars/Base"), link, None), None);
        assert_eq!(
            system_zone_identifier(Some(":Europe/Paris"), link, None).as_deref(),
            Some("Europe/Paris")
        );
    }

    #[test]
    fn strict_addition_rejects_a_clamped_day() {
        let day = |month, day| days_from_civil(2028, month, day);
        let month = Period::new(0, 1, 0, 0).encode();
        assert_eq!(add_period_days_strict(day(1, 31), month), None);
        assert_eq!(add_period_days_strict(day(1, 29), month), Some(day(2, 29)));
        let month_and_day = Period::new(0, 1, 0, 1).encode();
        assert_eq!(
            add_period_days_strict(day(1, 29), month_and_day),
            Some(day(3, 1))
        );
    }

    #[test]
    fn period_composition_checks_every_component() {
        let one = Period::new(1, 2, 3, 4).encode();
        let sum = period_combine(one, one, false).unwrap();
        assert_eq!(Period::decode(sum).parts(), [2, 4, 6, 8]);
        assert_eq!(
            Period::decode(period_scale(one, -2).unwrap()).parts(),
            [-2, -4, -6, -8]
        );
        assert_eq!(period_scale(one, i64::from(i32::MAX)), None);
        let max = Period::new(i32::MAX, 0, 0, 0).encode();
        assert_eq!(period_combine(max, one, false), None);
    }
}
