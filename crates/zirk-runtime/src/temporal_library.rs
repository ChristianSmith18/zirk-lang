//! ABI for the `std.time` operations in `zirk_runtime_core::temporal_library`.
//! Every fallible operation is an `_ok` probe followed by a `_value` read.
//! 128-bit values cross the boundary by pointer.

use std::ffi::c_void;

use zirk_runtime_core::locale;
use zirk_runtime_core::temporal::{civil_from_days, datetime_pack};
use zirk_runtime_core::temporal_library as library;
use zirk_runtime_core::temporal_library::CivilKind;

use crate::string::alloc_owned;
use crate::temporal::unit_str;

/// # Safety
/// `period` and `other` must point to `Period` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_period_combine_ok(
    period: *const i128,
    other: *const i128,
    subtract: bool,
) -> bool {
    let (period, other) = unsafe { (period.read_unaligned(), other.read_unaligned()) };
    library::period_combine(period, other, subtract).is_some()
}

/// # Safety
/// As [`zirk_rt_period_combine_ok`]; `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_period_combine_value(
    out: *mut i128,
    period: *const i128,
    other: *const i128,
    subtract: bool,
) {
    let (period, other) = unsafe { (period.read_unaligned(), other.read_unaligned()) };
    let result = library::period_combine(period, other, subtract).unwrap_or(0);
    unsafe { out.write(result) };
}

/// # Safety
/// `period` must point to a `Period` value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_period_scale_ok(period: *const i128, factor: i64) -> bool {
    library::period_scale(unsafe { period.read_unaligned() }, factor).is_some()
}

/// # Safety
/// As [`zirk_rt_period_scale_ok`]; `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_period_scale_value(
    out: *mut i128,
    period: *const i128,
    factor: i64,
) {
    let result = library::period_scale(unsafe { period.read_unaligned() }, factor).unwrap_or(0);
    unsafe { out.write(result) };
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_temporal_name(table: i32, index: i32) -> *mut c_void {
    alloc_owned(library::temporal_name(table, index))
}

/// # Safety
/// `period` must point to a `Period` value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_period_add_date_strict_ok(days: i64, period: *const i128) -> bool {
    library::add_period_days_strict(days, unsafe { period.read_unaligned() }).is_some()
}

/// # Safety
/// The pointers must be 128-bit values and the handles `String`s.
unsafe fn duration_in_zone(
    start: *const i128,
    period: *const i128,
    zone: *const c_void,
    overlap: *const c_void,
    gap: *const c_void,
) -> Result<i64, zirk_runtime_core::zoned_temporal::TemporalError> {
    unsafe {
        library::period_duration(
            start.read_unaligned(),
            period.read_unaligned(),
            unit_str(zone),
            unit_str(overlap),
            unit_str(gap),
        )
    }
}

/// Zero when `start + period` resolves in the zone, otherwise the stable
/// temporal error code.
///
/// # Safety
/// The pointers must be 128-bit values and the handles `String`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_period_duration_error_kind(
    start: *const i128,
    period: *const i128,
    zone: *const c_void,
    overlap: *const c_void,
    gap: *const c_void,
) -> i32 {
    unsafe { duration_in_zone(start, period, zone, overlap, gap) }
        .err()
        .map_or(0, |error| error.stable_code())
}

/// # Safety
/// As [`zirk_rt_period_duration_error_kind`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_period_duration_value(
    start: *const i128,
    period: *const i128,
    zone: *const c_void,
    overlap: *const c_void,
    gap: *const c_void,
) -> i64 {
    unsafe { duration_in_zone(start, period, zone, overlap, gap) }.unwrap_or(0)
}

/// # Safety
/// `operand` must be a 128-bit value and the handles `String`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_zoned_datetime_change_error_kind(
    value: *const c_void,
    operation: i32,
    operand: *const i128,
    overlap: *const c_void,
    gap: *const c_void,
) -> i32 {
    unsafe {
        library::zoned_change(
            unit_str(value),
            operation,
            operand.read_unaligned(),
            unit_str(overlap),
            unit_str(gap),
        )
    }
    .err()
    .map_or(0, |error| error.stable_code())
}

/// # Safety
/// As [`zirk_rt_zoned_datetime_change_error_kind`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_zoned_datetime_change_value(
    value: *const c_void,
    operation: i32,
    operand: *const i128,
    overlap: *const c_void,
    gap: *const c_void,
) -> *mut c_void {
    let changed = unsafe {
        library::zoned_change(
            unit_str(value),
            operation,
            operand.read_unaligned(),
            unit_str(overlap),
            unit_str(gap),
        )
    };
    alloc_owned(
        &changed
            .map(|value| value.encode_runtime_value())
            .unwrap_or_default(),
    )
}

/// # Safety
/// The handles must be `String`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_zoned_datetime_format_locale_ok(
    value: *const c_void,
    locale: *const c_void,
    style: *const c_void,
) -> bool {
    unsafe {
        library::zoned_format_locale(unit_str(value), unit_str(locale), unit_str(style)).is_ok()
    }
}

/// # Safety
/// The handles must be `String`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_zoned_datetime_format_locale_value(
    value: *const c_void,
    locale: *const c_void,
    style: *const c_void,
) -> *mut c_void {
    let text =
        unsafe { library::zoned_format_locale(unit_str(value), unit_str(locale), unit_str(style)) };
    alloc_owned(&text.unwrap_or_default())
}

fn month_name(days: i64, locale_tag: &str) -> Result<String, locale::LocaleError> {
    let (_, month, _) = civil_from_days(days);
    locale::month_name(month as u8, locale_tag)
}

/// # Safety
/// `locale` must be a `String` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_date_month_name_ok(days: i64, locale: *const c_void) -> bool {
    month_name(days, unsafe { unit_str(locale) }).is_ok()
}

/// # Safety
/// `locale` must be a `String` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_date_month_name_value(
    days: i64,
    locale: *const c_void,
) -> *mut c_void {
    alloc_owned(&month_name(days, unsafe { unit_str(locale) }).unwrap_or_default())
}

/// # Safety
/// The handles must be `String`s.
unsafe fn parsed(text: *const c_void, pattern: *const c_void, kind: CivilKind) -> Option<i128> {
    unsafe { library::parse_pattern(unit_str(text), unit_str(pattern), kind) }
}

macro_rules! pattern_parse {
    ($ok:ident, $value:ident, $kind:expr) => {
        /// # Safety
        /// The handles must be `String`s.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $ok(text: *const c_void, pattern: *const c_void) -> bool {
            unsafe { parsed(text, pattern, $kind) }.is_some()
        }

        /// # Safety
        /// The handles must be `String`s.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $value(text: *const c_void, pattern: *const c_void) -> i64 {
            unsafe { parsed(text, pattern, $kind) }.unwrap_or(0) as i64
        }
    };
}

pattern_parse!(
    zirk_rt_date_parse_pattern_ok,
    zirk_rt_date_parse_pattern_value,
    CivilKind::Date
);
pattern_parse!(
    zirk_rt_time_parse_pattern_ok,
    zirk_rt_time_parse_pattern_value,
    CivilKind::Time
);

/// # Safety
/// The handles must be `String`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_datetime_parse_pattern_ok(
    text: *const c_void,
    pattern: *const c_void,
) -> bool {
    unsafe { parsed(text, pattern, CivilKind::DateTime) }.is_some()
}

/// # Safety
/// `out` must be writable and the handles `String`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_datetime_parse_pattern_value(
    out: *mut i128,
    text: *const c_void,
    pattern: *const c_void,
) {
    let value = unsafe { parsed(text, pattern, CivilKind::DateTime) };
    unsafe { out.write(value.unwrap_or_else(|| datetime_pack(0, 0))) };
}

fn system_zone() -> Option<String> {
    let tz = std::env::var_os("TZ").map(|value| value.to_string_lossy().into_owned());
    #[cfg(unix)]
    let (link, file) = (
        std::fs::read_link("/etc/localtime")
            .ok()
            .map(|path| path.to_string_lossy().into_owned()),
        std::fs::read_to_string("/etc/timezone").ok(),
    );
    // Other hosts name their zone outside the IANA database; only `TZ` is read.
    #[cfg(not(unix))]
    let (link, file): (Option<String>, Option<String>) = (None, None);
    library::system_zone_identifier(tz.as_deref(), link.as_deref(), file.as_deref())
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_timezone_system_ok() -> bool {
    system_zone().is_some()
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_timezone_system_value() -> *mut c_void {
    alloc_owned(&system_zone().unwrap_or_default())
}
