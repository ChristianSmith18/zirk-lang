//! Platform-neutral operations for Zirk `Duration` values.
//!
//! A duration is an exact signed count of nanoseconds.  This module contains
//! only value operations; host handles and ABI allocation stay in the native
//! runtime.

pub const NANOS_PER_DAY: i128 = 86_400_000_000_000;
const UNITS: &[(&str, i128)] = &[
    ("w", 604_800_000_000_000),
    ("d", NANOS_PER_DAY),
    ("h", 3_600_000_000_000),
    ("m", 60_000_000_000),
    ("s", 1_000_000_000),
    ("ms", 1_000_000),
    ("us", 1_000),
    ("ns", 1),
];

pub fn format(nanos: i64) -> String {
    if nanos == 0 {
        return "0s".to_owned();
    }
    let magnitude = (nanos as i128).abs();
    for &(suffix, unit) in UNITS {
        if magnitude < unit {
            continue;
        }
        let whole = magnitude / unit;
        let rest = magnitude % unit;
        let sign = if nanos < 0 { "-" } else { "" };
        if rest == 0 {
            return format!("{sign}{whole}{suffix}");
        }
        let mut non_decimal_factor = unit;
        while non_decimal_factor % 2 == 0 {
            non_decimal_factor /= 2;
        }
        while non_decimal_factor % 5 == 0 {
            non_decimal_factor /= 5;
        }
        if rest % non_decimal_factor != 0 {
            continue;
        }
        let mut scaled = rest;
        let mut digits = 0;
        while scaled % unit != 0 {
            scaled *= 10;
            digits += 1;
        }
        return format!(
            "{sign}{whole}.{numerator:0digits$}{suffix}",
            numerator = scaled / unit
        );
    }
    unreachable!("nanoseconds always render")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarError {
    DivisionByZero,
    NonFiniteResult,
    Overflow,
}

/// Converts the computed scalar result using the existing truncation-toward-
/// zero rule, while rejecting NaN, infinity, and values outside the i64 range.
fn scalar_result(value: f64) -> Result<i64, ScalarError> {
    if value.is_nan() {
        return Err(ScalarError::NonFiniteResult);
    }
    if !value.is_finite() {
        return Err(ScalarError::Overflow);
    }
    // `i64::MAX as f64` rounds up to 2^63, so the upper bound is exclusive.
    let upper_exclusive = 9_223_372_036_854_775_808.0_f64;
    let lower_inclusive = -upper_exclusive;
    if value < lower_inclusive || value >= upper_exclusive {
        return Err(ScalarError::Overflow);
    }
    Ok(value.trunc() as i64)
}

pub fn multiply(nanos: i64, scalar: f64) -> Result<i64, ScalarError> {
    scalar_result(nanos as f64 * scalar)
}

pub fn divide(nanos: i64, scalar: f64) -> Result<i64, ScalarError> {
    if scalar == 0.0 {
        return Err(ScalarError::DivisionByZero);
    }
    scalar_result(nanos as f64 / scalar)
}

pub fn ratio(left: i64, right: i64) -> f64 {
    left as f64 / right as f64
}

/// `d.round(unit)` — nearest multiple of `unit`, halves away from zero.
/// A zero unit returns `nanos` unchanged.
pub fn round(nanos: i64, unit: i64) -> i64 {
    if unit == 0 {
        return nanos;
    }
    let n = nanos as i128;
    let u = unit as i128;
    let q = n / u;
    let r = n % u;
    let q = if 2 * r.abs() >= u.abs() {
        q + r.signum()
    } else {
        q
    };
    (q * u) as i64
}

/// `d.floor(unit)` — largest multiple of `unit` not greater than the value.
pub fn floor(nanos: i64, unit: i64) -> i64 {
    if unit == 0 {
        return nanos;
    }
    let n = nanos as i128;
    let u = unit as i128;
    let mut q = n / u;
    let r = n % u;
    if r != 0 && (n < 0) != (u < 0) {
        q -= 1;
    }
    (q * u) as i64
}

/// `d.ceil(unit)` — smallest multiple of `unit` not less than the value.
pub fn ceil(nanos: i64, unit: i64) -> i64 {
    if unit == 0 {
        return nanos;
    }
    let n = nanos as i128;
    let u = unit as i128;
    let mut q = n / u;
    let r = n % u;
    if r != 0 && (n < 0) == (u < 0) {
        q += 1;
    }
    (q * u) as i64
}

/// `d.truncate(unit)` — multiple of `unit` toward zero.
pub fn truncate(nanos: i64, unit: i64) -> i64 {
    if unit == 0 {
        return nanos;
    }
    let n = nanos as i128;
    let u = unit as i128;
    ((n / u) * u) as i64
}

const NANOS_PER_HOUR: i128 = 3_600_000_000_000;
const NANOS_PER_MINUTE: i128 = 60_000_000_000;
const NANOS_PER_SECOND: i128 = 1_000_000_000;
const NANOS_PER_MILLI: i128 = 1_000_000;
const NANOS_PER_MICRO: i128 = 1_000;

/// Renders a nanosecond count as an ISO 8601 duration, e.g. `PT1H30M5.123S`.
pub fn format_iso(nanos: i64) -> String {
    if nanos == 0 {
        return "PT0S".to_string();
    }
    let sign = if nanos < 0 { "-" } else { "" };
    let m = (nanos as i128).wrapping_abs();
    let days = m / NANOS_PER_DAY;
    let m = m % NANOS_PER_DAY;
    let hours = m / NANOS_PER_HOUR;
    let m = m % NANOS_PER_HOUR;
    let minutes = m / NANOS_PER_MINUTE;
    let m = m % NANOS_PER_MINUTE;
    let seconds = m / NANOS_PER_SECOND;
    let subsecond = (m % NANOS_PER_SECOND) as i64;
    let mut text = if days > 0 {
        format!("{sign}P{days}DT{hours}H{minutes}M{seconds}")
    } else {
        format!("{sign}PT{hours}H{minutes}M{seconds}")
    };
    if subsecond == 0 {
        text.push('S');
    } else {
        let frac = format!("{subsecond:09}");
        let frac = frac.trim_end_matches('0');
        text.push('.');
        text.push_str(frac);
        text.push('S');
    }
    text
}

/// `d.format(template)` — typed `%` placeholders for the duration's
/// components. Supported: `%w` weeks, `%d` days, `%h` hours, `%m` minutes,
/// `%s` seconds, `%ms` milliseconds, `%us` microseconds, `%ns` nanoseconds,
/// `%%` a literal `%`. All component values are from the magnitude.
pub fn format_template(nanos: i64, template: &str) -> String {
    let sign = if nanos < 0 { "-" } else { "" };
    let m = (nanos as i128).wrapping_abs();
    let days_total = m / NANOS_PER_DAY;
    let m = m % NANOS_PER_DAY;
    let hours = m / NANOS_PER_HOUR;
    let m = m % NANOS_PER_HOUR;
    let minutes = m / NANOS_PER_MINUTE;
    let m = m % NANOS_PER_MINUTE;
    let seconds = m / NANOS_PER_SECOND;
    let m = m % NANOS_PER_SECOND;
    let ms = m / NANOS_PER_MILLI;
    let m = m % NANOS_PER_MILLI;
    let us = m / NANOS_PER_MICRO;
    let ns = m % NANOS_PER_MICRO;

    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('%') => {
                out.push('%');
                chars.next();
            }
            Some('w') => {
                out.push_str(&(days_total / 7).to_string());
                chars.next();
            }
            Some('d') => {
                out.push_str(&days_total.to_string());
                chars.next();
            }
            Some('h') => {
                out.push_str(&hours.to_string());
                chars.next();
            }
            Some('m') => {
                chars.next();
                if matches!(chars.peek(), Some('s')) {
                    out.push_str(&ms.to_string());
                    chars.next();
                } else {
                    out.push_str(&minutes.to_string());
                }
            }
            Some('s') => {
                out.push_str(&seconds.to_string());
                chars.next();
            }
            Some('u') => {
                chars.next();
                if matches!(chars.peek(), Some('s')) {
                    out.push_str(&us.to_string());
                    chars.next();
                } else {
                    out.push('?');
                }
            }
            Some('n') => {
                chars.next();
                if matches!(chars.peek(), Some('s')) {
                    out.push_str(&ns.to_string());
                    chars.next();
                } else {
                    out.push('?');
                }
            }
            _ => out.push('?'),
        }
    }
    format!("{sign}{out}")
}

/// Nanoseconds of each named component, in the order [`from_components`]
/// takes them: weeks, days, hours, minutes, seconds, milliseconds,
/// microseconds, nanoseconds.
const COMPONENT_NANOS: [i128; 8] = [
    7 * NANOS_PER_DAY,
    NANOS_PER_DAY,
    NANOS_PER_HOUR,
    NANOS_PER_MINUTE,
    NANOS_PER_SECOND,
    NANOS_PER_MILLI,
    NANOS_PER_MICRO,
    1,
];

/// Sums named components exactly; `None` when the total is not a `Duration`.
pub fn from_components(components: [i64; 8]) -> Option<i64> {
    // Every product fits `i128` with room for all eight terms.
    let total = components
        .iter()
        .zip(COMPONENT_NANOS)
        .try_fold(0_i128, |total, (&count, unit)| {
            total.checked_add(i128::from(count).checked_mul(unit)?)
        })?;
    i64::try_from(total).ok()
}

/// Why a duration text was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseDurationError {
    /// The text is not a compact or ISO 8601 time-form duration. This
    /// includes calendar units (years and months).
    Syntax,
    /// The quantity does not fit a `Duration` or is finer than a nanosecond.
    Range,
}

/// Parses the compact form (`1h30m`, `1.5s`, `-2w 3d`) or the ISO 8601 time
/// form (`P1DT2H`, `-PT0.5S`), each with an optional leading sign.
pub fn parse(text: &str) -> Result<i64, ParseDurationError> {
    let (negative, body) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let magnitude = match body.strip_prefix('P') {
        Some(rest) => parse_iso_magnitude(rest)?,
        None => parse_compact_magnitude(body)?,
    };
    let value = if negative { -magnitude } else { magnitude };
    i64::try_from(value).map_err(|_| ParseDurationError::Range)
}

/// Splits one leading `digits[(.|,)digits]` number off `text`.
fn split_number(text: &str, comma: bool) -> Result<(&str, &str, &str), ParseDurationError> {
    let digits = |text: &str| {
        text.find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len())
    };
    let end = digits(text);
    if end == 0 {
        return Err(ParseDurationError::Syntax);
    }
    let (whole, rest) = text.split_at(end);
    let Some(after) = rest
        .strip_prefix('.')
        .or_else(|| rest.strip_prefix(',').filter(|_| comma))
    else {
        return Ok((whole, "", rest));
    };
    let end = digits(after);
    if end == 0 {
        return Err(ParseDurationError::Syntax);
    }
    Ok((whole, &after[..end], &after[end..]))
}

/// `whole.fraction` of `unit`, exactly, added to `total`.
fn add_quantity(
    total: i128,
    whole: &str,
    fraction: &str,
    unit: i128,
) -> Result<i128, ParseDurationError> {
    let range = ParseDurationError::Range;
    let whole: i128 = whole.parse().map_err(|_| range)?;
    let mut value = whole.checked_mul(unit).ok_or(range)?;
    let fraction = fraction.trim_end_matches('0');
    if !fraction.is_empty() {
        let scale = u32::try_from(fraction.len())
            .ok()
            .and_then(|length| 10_i128.checked_pow(length))
            .ok_or(range)?;
        let numerator: i128 = fraction.parse().map_err(|_| range)?;
        let scaled = numerator.checked_mul(unit).ok_or(range)?;
        if scaled % scale != 0 {
            return Err(range);
        }
        value = value.checked_add(scaled / scale).ok_or(range)?;
    }
    total.checked_add(value).ok_or(range)
}

fn parse_compact_magnitude(mut text: &str) -> Result<i128, ParseDurationError> {
    let mut total = 0;
    // Units appear at most once, from the largest to the smallest.
    let mut next = 0;
    loop {
        let (whole, fraction, rest) = split_number(text, false)?;
        let end = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let (suffix, rest) = rest.split_at(end);
        let position = UNITS[next..]
            .iter()
            .position(|(name, _)| *name == suffix)
            .ok_or(ParseDurationError::Syntax)?;
        total = add_quantity(total, whole, fraction, UNITS[next + position].1)?;
        next += position + 1;
        // Only the last component may have a fraction, as in the ISO form.
        if !fraction.is_empty() && !rest.is_empty() {
            return Err(ParseDurationError::Syntax);
        }
        if rest.is_empty() {
            return Ok(total);
        }
        text = rest.strip_prefix(' ').unwrap_or(rest);
    }
}

fn parse_iso_magnitude(mut text: &str) -> Result<i128, ParseDurationError> {
    const DATE: [(u8, i128); 2] = [(b'W', 7 * NANOS_PER_DAY), (b'D', NANOS_PER_DAY)];
    const TIME: [(u8, i128); 3] = [
        (b'H', NANOS_PER_HOUR),
        (b'M', NANOS_PER_MINUTE),
        (b'S', NANOS_PER_SECOND),
    ];
    let mut total = 0;
    let mut units: &[(u8, i128)] = &DATE;
    let mut in_time = false;
    let mut components = 0;
    let mut time_components = 0;
    while !text.is_empty() {
        if !in_time && let Some(rest) = text.strip_prefix('T') {
            text = rest;
            in_time = true;
            units = &TIME;
            continue;
        }
        let (whole, fraction, rest) = split_number(text, true)?;
        let designator = *rest.as_bytes().first().ok_or(ParseDurationError::Syntax)?;
        let position = units
            .iter()
            .position(|(name, _)| *name == designator)
            .ok_or(ParseDurationError::Syntax)?;
        total = add_quantity(total, whole, fraction, units[position].1)?;
        units = &units[position + 1..];
        text = &rest[1..];
        components += 1;
        time_components += usize::from(in_time);
        // ISO 8601 allows a fraction on the last component only.
        if !fraction.is_empty() && !text.is_empty() {
            return Err(ParseDurationError::Syntax);
        }
    }
    if components == 0 || (in_time && time_components == 0) {
        return Err(ParseDurationError::Syntax);
    }
    Ok(total)
}

/// `d.humanize(max_units)` — readable, multi-unit description with the
/// default English abbreviations. [`humanize_locale`] is the localized form.
pub fn humanize(nanos: i64, max_units: i32) -> String {
    if nanos == 0 {
        return "0s".to_string();
    }
    let sign = if nanos < 0 { "-" } else { "" };
    let mut m = (nanos as i128).wrapping_abs();
    let mut parts = Vec::new();
    for &(name, unit) in UNITS {
        if m == 0 {
            break;
        }
        let whole = m / unit;
        if whole == 0 {
            continue;
        }
        m %= unit;
        parts.push(format!("{whole}{name}"));
        if max_units > 0 && parts.len() == max_units as usize {
            break;
        }
    }
    if parts.is_empty() {
        "0s".to_string()
    } else {
        format!("{sign}{}", parts.join(" "))
    }
}

/// `d.humanize(locale, max_units)` — unit names, plural rules, number
/// formatting and list joining of `locale`, from ICU4X 2.4 compiled data
/// (CLDR 49). Accepts the locales civil formatting supports.
pub fn humanize_locale(
    nanos: i64,
    locale: &str,
    max_units: i32,
) -> Result<String, crate::locale::LocaleError> {
    use icu_experimental::duration::options::{DurationFormatterOptions, FieldDisplay};
    use icu_experimental::duration::{
        Duration, DurationFormatter, DurationSign, ValidatedDurationFormatterOptions,
        options::BaseStyle,
    };

    let locale = crate::locale::require_locale_data(locale)?;
    let unavailable = crate::locale::LocaleError::DataUnavailable;

    let mut remaining = (nanos as i128).wrapping_abs();
    let mut counts = [0_u64; 8];
    let mut taken = 0;
    for (count, unit) in counts.iter_mut().zip(COMPONENT_NANOS) {
        let whole = remaining / unit;
        if whole == 0 {
            continue;
        }
        remaining %= unit;
        *count = whole as u64;
        taken += 1;
        if max_units > 0 && taken == max_units {
            break;
        }
    }
    let [
        weeks,
        days,
        hours,
        minutes,
        seconds,
        milliseconds,
        microseconds,
        nanoseconds,
    ] = counts;
    let mut duration = Duration::new();
    if nanos < 0 {
        duration.sign = DurationSign::Negative;
    }
    duration.weeks = weeks;
    duration.days = days;
    duration.hours = hours;
    duration.minutes = minutes;
    duration.seconds = seconds;
    duration.milliseconds = milliseconds;
    duration.microseconds = microseconds;
    duration.nanoseconds = nanoseconds;

    let mut options = DurationFormatterOptions::default();
    options.base = BaseStyle::Long;
    if nanos == 0 {
        options.second_visibility = Some(FieldDisplay::Always);
    }
    let options = ValidatedDurationFormatterOptions::validate(options).map_err(|_| unavailable)?;
    let formatter =
        DurationFormatter::try_new((&locale).into(), options).map_err(|_| unavailable)?;
    Ok(formatter.format(&duration).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_scalar_conversions_are_truncated_and_range_checked() {
        assert_eq!(multiply(5, 0.5), Ok(2));
        assert_eq!(multiply(-5, 0.5), Ok(-2));
        assert_eq!(multiply(i64::MIN, 1.0), Ok(i64::MIN));
        assert_eq!(multiply(i64::MAX, 2.0), Err(ScalarError::Overflow));
        assert_eq!(
            multiply(0, f64::INFINITY),
            Err(ScalarError::NonFiniteResult)
        );
        assert_eq!(divide(1, 0.0), Err(ScalarError::DivisionByZero));
        assert_eq!(divide(i64::MIN, -1.0), Err(ScalarError::Overflow));
        assert_eq!(divide(7, 2.0), Ok(3));
    }

    #[test]
    fn formats_exact_duration_literals() {
        assert_eq!(format(1_500_000_000), "1.5s");
        assert_eq!(format(3_660_000_000_000), "61m");
        assert_eq!(format(-1_500), "-1.5us");
        assert_eq!(format(i64::MIN), "-9223372036.854775808s");
    }
}

#[cfg(test)]
mod library_tests {
    use super::*;

    const HOUR: i64 = 3_600_000_000_000;
    const MINUTE: i64 = 60_000_000_000;
    const SECOND: i64 = 1_000_000_000;

    #[test]
    fn components_sum_and_overflow() {
        assert_eq!(
            from_components([0, 0, 1, -30, 0, 0, 0, 0]),
            Some(30 * MINUTE)
        );
        assert_eq!(from_components([i64::MAX, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(
            from_components([0, 0, 0, 0, 0, 0, 0, i64::MIN]),
            Some(i64::MIN)
        );
    }

    #[test]
    fn parses_compact_and_iso_forms_and_rejects_calendar_units() {
        assert_eq!(parse("1h30m"), Ok(HOUR + 30 * MINUTE));
        assert_eq!(parse("-1h 30m"), Ok(-(HOUR + 30 * MINUTE)));
        assert!(parse("1.5h30m").is_err());
        assert_eq!(parse("+1.5s"), Ok(SECOND + SECOND / 2));
        assert_eq!(parse("PT1,5M"), Ok(90 * SECOND));
        assert_eq!(parse("-PT0.5S"), Ok(-SECOND / 2));
        for text in [
            "P1M", "P1Y", "1mo", "1y", "30m1h", "1h1h", "PT", "P", "", "-",
        ] {
            assert_eq!(parse(text), Err(ParseDurationError::Syntax), "{text}");
        }
        assert_eq!(parse("9999999999999w"), Err(ParseDurationError::Range));
    }

    #[test]
    fn rendered_forms_round_trip_at_the_limits() {
        for value in [0, 1, -1, 90 * SECOND, i64::MAX, i64::MIN] {
            assert_eq!(parse(&format(value)), Ok(value), "{}", format(value));
        }
    }

    #[test]
    fn localized_text_follows_each_locales_plural_rules() {
        let value = HOUR + 2 * MINUTE;
        for (locale, expected) in [
            ("en", "1 hour, 2 minutes"),
            ("es", "1 hora y 2 minutos"),
            ("fr", "1\u{a0}heure et 2 minutes"),
            ("ru", "1 час 2 минуты"),
            ("ar", "ساعة ودقيقتان"),
        ] {
            assert_eq!(
                humanize_locale(value, locale, 0).as_deref(),
                Ok(expected),
                "{locale}"
            );
        }
        assert_eq!(
            humanize_locale(5 * HOUR + 5 * MINUTE, "ru", 0).as_deref(),
            Ok("5 часов 5 минут")
        );
        assert_eq!(
            humanize_locale(value, "es", 1).as_deref(),
            Ok("1 hora"),
            "max_units limits the parts"
        );
        for locale in ["qqq", "not a tag", ""] {
            assert!(humanize_locale(value, locale, 0).is_err(), "{locale}");
        }
        assert_eq!(humanize(value, 0), "1h 2m");
    }
}
