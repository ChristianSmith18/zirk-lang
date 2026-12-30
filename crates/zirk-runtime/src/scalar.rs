//! Runtime helpers for the integer and float member surface
//! (`native-type-member-surface`).
//!
//! The `zirk_float_*` helpers here back the IEEE 754 binary `Float`
//! family (surface name), unchanged. The exact base-ten `Decimal` type has its
//! own module, [`crate::decimal`].
//!
//! Integers travel as `i128` — wide enough for every `Int`/`UInt` width —
//! with `bits` and `signed` parameters carrying the width semantics the
//! receiver's static type implies. Narrow-width results are masked or
//! sign-wrapped here; lowering truncates the `i128` back to the receiver's
//! width, so the helper only has to produce the mathematically right bits
//! in the low `bits` positions.
//!
//! `checked_*` and `parse` are split into an `ok` status call and a
//! `value` call: the helpers are pure, so computing them twice is cheap
//! and keeps the `Result<T, E>` construction in lowering, where the
//! `Ok`/`Error` variants live.
//!
//! Every `zirk_int_*` extern here that touches an `i128` (as a parameter
//! or as the return) crosses the FFI boundary by pointer, not by value:
//! Rust's `i128`/`u128` C-ABI lowering is not guaranteed to match LLVM's
//! default lowering for a plain 128-bit value on every target, and on
//! Windows x64 the two genuinely disagree, producing a
//! `STATUS_ACCESS_VIOLATION` at the call site. `crates/zirk-codegen-llvm`'s
//! `emit.rs` recognizes the `zirk_int_` prefix and spills/loads through
//! `alloca`d stack slots to match. Each public wrapper here is a thin
//! pointer-marshalling shim around a private, ordinary-by-value `_impl`
//! helper, so the arithmetic itself stays simple and testable.

use std::ffi::c_void;

use crate::string::{alloc_owned, borrow};
use zirk_runtime_core::scalar as core_scalar;

/// Masks `value` to `bits` and sign-extends when `signed` is set, so
/// arithmetic on narrow widths observes the same wrap points the type
/// system promises.
fn normalize(value: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::normalize(value, bits, signed)
}

/// `v.abs()` — the magnitude. The `MIN` case never reaches here: lowering
/// throws `ArithmeticOverflowError` first.
fn abs_impl(value: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::int_abs(value, bits, signed)
}

/// # Safety
///
/// `out` and `value` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_abs(out: *mut i128, value: *const i128, bits: i32, signed: i32) {
    unsafe { *out = abs_impl(*value, bits, signed) };
}

/// `v.sign()` — `-1`, `0`, or `1`.
fn sign_impl(value: i128, bits: i32, signed: i32) -> i32 {
    core_scalar::int_sign(value, bits, signed)
}

/// # Safety
///
/// `value` must be a valid `i128` pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_sign(value: *const i128, bits: i32, signed: i32) -> i32 {
    sign_impl(unsafe { *value }, bits, signed)
}

/// `v.min(other)`.
fn min_impl(value: i128, other: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::int_min(value, other, bits, signed)
}

/// # Safety
///
/// `out`, `value`, and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_min(
    out: *mut i128,
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = min_impl(*value, *other, bits, signed) };
}

/// `v.max(other)`.
fn max_impl(value: i128, other: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::int_max(value, other, bits, signed)
}

/// # Safety
///
/// `out`, `value`, and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_max(
    out: *mut i128,
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = max_impl(*value, *other, bits, signed) };
}

/// `v.clamp(lo, hi)`.
fn clamp_impl(value: i128, lo: i128, hi: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::int_clamp(value, lo, hi, bits, signed)
}

/// # Safety
///
/// `out`, `value`, `lo`, and `hi` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_clamp(
    out: *mut i128,
    value: *const i128,
    lo: *const i128,
    hi: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = clamp_impl(*value, *lo, *hi, bits, signed) };
}

/// `v.is_zero()`.
///
/// # Safety
///
/// `value` must be a valid `i128` pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_is_zero(value: *const i128) -> bool {
    (unsafe { *value }) == 0
}

/// `v.is_even()`.
///
/// # Safety
///
/// `value` must be a valid `i128` pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_is_even(value: *const i128) -> bool {
    (unsafe { *value }) % 2 == 0
}

/// `v.is_odd()`.
///
/// # Safety
///
/// `value` must be a valid `i128` pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_is_odd(value: *const i128) -> bool {
    (unsafe { *value }) % 2 != 0
}

/// `v.bit_count()` — one bits within the width.
fn bit_count_impl(value: i128, bits: i32) -> i32 {
    core_scalar::int_bit_count(value, bits)
}

/// # Safety
///
/// `value` must be a valid `i128` pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_bit_count(value: *const i128, bits: i32) -> i32 {
    bit_count_impl(unsafe { *value }, bits)
}

/// `v.leading_zeros()` — width-scoped, so `(0: UInt8)` answers `8`.
fn leading_zeros_impl(value: i128, bits: i32) -> i32 {
    core_scalar::int_leading_zeros(value, bits)
}

/// # Safety
///
/// `value` must be a valid `i128` pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_leading_zeros(value: *const i128, bits: i32) -> i32 {
    leading_zeros_impl(unsafe { *value }, bits)
}

/// `v.trailing_zeros()`.
fn trailing_zeros_impl(value: i128, bits: i32) -> i32 {
    core_scalar::int_trailing_zeros(value, bits)
}

/// # Safety
///
/// `value` must be a valid `i128` pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_trailing_zeros(value: *const i128, bits: i32) -> i32 {
    trailing_zeros_impl(unsafe { *value }, bits)
}

/// `v.rotate_left(n)` — wraps bits within the width.
fn rotate_left_impl(value: i128, n: i64, bits: i32) -> i128 {
    core_scalar::int_rotate_left(value, n, bits)
}

/// # Safety
///
/// `out` and `value` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_rotate_left(
    out: *mut i128,
    value: *const i128,
    n: i64,
    bits: i32,
) {
    unsafe { *out = rotate_left_impl(*value, n, bits) };
}

/// `v.rotate_right(n)`.
fn rotate_right_impl(value: i128, n: i64, bits: i32) -> i128 {
    core_scalar::int_rotate_right(value, n, bits)
}

/// # Safety
///
/// `out` and `value` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_rotate_right(
    out: *mut i128,
    value: *const i128,
    n: i64,
    bits: i32,
) {
    unsafe { *out = rotate_right_impl(*value, n, bits) };
}

/// `v.wrapping_add(other)` — and `sub`/`mul` below: arithmetic that wraps
/// at the width, the deliberate form of what `+` traps on.
fn wrapping_add_impl(value: i128, other: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::int_wrapping_add(value, other, bits, signed)
}

/// # Safety
///
/// `out`, `value`, and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_wrapping_add(
    out: *mut i128,
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = wrapping_add_impl(*value, *other, bits, signed) };
}

/// `v.wrapping_sub(other)`.
fn wrapping_sub_impl(value: i128, other: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::int_wrapping_sub(value, other, bits, signed)
}

/// # Safety
///
/// `out`, `value`, and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_wrapping_sub(
    out: *mut i128,
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = wrapping_sub_impl(*value, *other, bits, signed) };
}

/// `v.wrapping_mul(other)`.
fn wrapping_mul_impl(value: i128, other: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::int_wrapping_mul(value, other, bits, signed)
}

/// # Safety
///
/// `out`, `value`, and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_wrapping_mul(
    out: *mut i128,
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = wrapping_mul_impl(*value, *other, bits, signed) };
}

/// `v.saturating_add(other)` — clamps at the width's bounds.
fn saturating_add_impl(value: i128, other: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::int_saturating_add(value, other, bits, signed)
}

/// # Safety
///
/// `out`, `value`, and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_saturating_add(
    out: *mut i128,
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = saturating_add_impl(*value, *other, bits, signed) };
}

/// `v.saturating_sub(other)`.
fn saturating_sub_impl(value: i128, other: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::int_saturating_sub(value, other, bits, signed)
}

/// # Safety
///
/// `out`, `value`, and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_saturating_sub(
    out: *mut i128,
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = saturating_sub_impl(*value, *other, bits, signed) };
}

/// `v.saturating_mul(other)`.
fn saturating_mul_impl(value: i128, other: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::int_saturating_mul(value, other, bits, signed)
}

/// # Safety
///
/// `out`, `value`, and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_saturating_mul(
    out: *mut i128,
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = saturating_mul_impl(*value, *other, bits, signed) };
}

/// Whether the operation fits the width — the `ok` half of `checked_*`.
fn checked_ok(result: Option<i128>, bits: i32, signed: i32) -> bool {
    core_scalar::int_checked_ok(result, bits, signed)
}

/// `v.checked_add(other)` — `ok` flag; `zirk_int_checked_add_value` reads
/// the wrapped result.
fn checked_add_ok_impl(value: i128, other: i128, bits: i32, signed: i32) -> bool {
    core_scalar::int_checked_add_ok(value, other, bits, signed)
}

/// # Safety
///
/// `value` and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_checked_add_ok(
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) -> bool {
    checked_add_ok_impl(unsafe { *value }, unsafe { *other }, bits, signed)
}

/// The wrapped `v + other` — only read when `checked_add_ok` is true.
///
/// # Safety
///
/// `out`, `value`, and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_checked_add_value(
    out: *mut i128,
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = wrapping_add_impl(*value, *other, bits, signed) };
}

/// `v.checked_sub(other)` — `ok` flag.
fn checked_sub_ok_impl(value: i128, other: i128, bits: i32, signed: i32) -> bool {
    core_scalar::int_checked_sub_ok(value, other, bits, signed)
}

/// # Safety
///
/// `value` and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_checked_sub_ok(
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) -> bool {
    checked_sub_ok_impl(unsafe { *value }, unsafe { *other }, bits, signed)
}

/// The wrapped `v - other`.
///
/// # Safety
///
/// `out`, `value`, and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_checked_sub_value(
    out: *mut i128,
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = wrapping_sub_impl(*value, *other, bits, signed) };
}

/// `v.checked_mul(other)` — `ok` flag.
fn checked_mul_ok_impl(value: i128, other: i128, bits: i32, signed: i32) -> bool {
    core_scalar::int_checked_mul_ok(value, other, bits, signed)
}

/// # Safety
///
/// `value` and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_checked_mul_ok(
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) -> bool {
    checked_mul_ok_impl(unsafe { *value }, unsafe { *other }, bits, signed)
}

/// The wrapped `v * other`.
///
/// # Safety
///
/// `out`, `value`, and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_checked_mul_value(
    out: *mut i128,
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = wrapping_mul_impl(*value, *other, bits, signed) };
}

/// `v.checked_div(other)` — `ok` flag; `other == 0` and the `MIN / -1`
/// wrap both fail.
fn checked_div_ok_impl(value: i128, other: i128, bits: i32, signed: i32) -> bool {
    core_scalar::int_checked_div_ok(value, other, bits, signed)
}

/// # Safety
///
/// `value` and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_checked_div_ok(
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) -> bool {
    checked_div_ok_impl(unsafe { *value }, unsafe { *other }, bits, signed)
}

/// `v / other` — only read when `checked_div_ok` is true.
fn checked_div_value_impl(value: i128, other: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::int_checked_div_value(value, other, bits, signed)
}

/// # Safety
///
/// `out`, `value`, and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_checked_div_value(
    out: *mut i128,
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = checked_div_value_impl(*value, *other, bits, signed) };
}

/// `v.checked_rem(other)` — `ok` flag.
fn checked_rem_ok_impl(value: i128, other: i128, bits: i32, signed: i32) -> bool {
    core_scalar::int_checked_rem_ok(value, other, bits, signed)
}

/// # Safety
///
/// `value` and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_checked_rem_ok(
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) -> bool {
    checked_rem_ok_impl(unsafe { *value }, unsafe { *other }, bits, signed)
}

/// `v % other` — only read when `checked_rem_ok` is true.
fn checked_rem_value_impl(value: i128, other: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::int_checked_rem_value(value, other, bits, signed)
}

/// # Safety
///
/// `out`, `value`, and `other` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_checked_rem_value(
    out: *mut i128,
    value: *const i128,
    other: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = checked_rem_value_impl(*value, *other, bits, signed) };
}

/// `IntN.parse(text)` — `ok` flag: the text is a valid decimal literal in
/// the width's range.
///
/// # Safety
///
/// `text` must be a `String` handle produced by this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_parse_ok(text: *const c_void, bits: i32, signed: i32) -> bool {
    let text = unsafe { borrow(text) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("")
        .trim();
    let parsed = core_scalar::parse_integer(text, 10, signed != 0);
    checked_ok(parsed, bits, signed)
}

/// `IntN.parse(text)` — the wrapped value; only read when
/// `zirk_int_parse_ok` is true.
///
/// # Safety
///
/// `out` must be a valid `i128` pointer, and `text` must be a `String`
/// handle produced by this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_parse_value(
    out: *mut i128,
    text: *const c_void,
    bits: i32,
    signed: i32,
) {
    let text = unsafe { borrow(text) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("")
        .trim();
    let parsed = core_scalar::parse_integer(text, 10, signed != 0).unwrap_or(0);
    unsafe { *out = normalize(parsed, bits, signed) };
}

/// `v.abs()` on a float.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_abs(value: f64) -> f64 {
    value.abs()
}

/// `v.sign()` — `-1`, `0`, or `1` (there is no `NaN` in Zirk, so no
/// fourth answer). The result is `Int32` to match the language surface.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_sign(value: f64) -> i32 {
    if value > 0.0 {
        1
    } else if value < 0.0 {
        -1
    } else {
        0
    }
}

/// `v.min(other)`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_min(value: f64, other: f64) -> f64 {
    value.min(other)
}

/// `v.max(other)`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_max(value: f64, other: f64) -> f64 {
    value.max(other)
}

/// `v.clamp(lo, hi)`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_clamp(value: f64, lo: f64, hi: f64) -> f64 {
    value.clamp(lo, hi)
}

/// `v.is_zero()`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_is_zero(value: f64) -> bool {
    value == 0.0
}

/// `v.floor()`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_floor(value: f64) -> f64 {
    value.floor()
}

/// `v.ceil()`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_ceil(value: f64) -> f64 {
    value.ceil()
}

/// `v.round()` — half away from zero, like the doc's `round` contract.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_round(value: f64) -> f64 {
    value.round()
}

/// `v.truncate()` — toward zero.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_truncate(value: f64) -> f64 {
    value.trunc()
}

/// `v.fraction()` — the part after the decimal point.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_fraction(value: f64) -> f64 {
    value.fract()
}

/// `v.is_finite()`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_is_finite(value: f64) -> bool {
    value.is_finite()
}

/// `v.is_infinite()`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_is_infinite(value: f64) -> bool {
    value.is_infinite()
}

/// `v.is_negative()`. The sign bit of a `NaN` depends on the processor, so a
/// `NaN` is never negative.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_is_negative(value: f64) -> bool {
    value.is_sign_negative() && !value.is_nan()
}

/// `v.pow(n)` — an integer exponent.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_pow(value: f64, n: i64) -> f64 {
    value.powi(n as i32)
}

/// `v.sqrt()` — the argument's non-negativity is checked in lowering,
/// which throws `FloatNanError` before this runs.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_float_sqrt(value: f64) -> f64 {
    value.sqrt()
}

/// `FloatN.parse(text)` — `ok` flag.
///
/// # Safety
///
/// `text` must be a `String` handle produced by this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_float_parse_ok(text: *const c_void) -> bool {
    let text = unsafe { borrow(text) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("")
        .trim();
    core_scalar::parse_float(text).is_some()
}

/// `v.to_string(radix: n)` — integer rendering in radix 2–36.
#[cfg(test)]
fn to_string_radix_impl(value: i128, radix: i32) -> String {
    core_scalar::format_integer_radix(value, radix)
}

/// # Safety
///
/// `value` must be a valid `i128` pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_to_string_radix(value: *const i128, radix: i32) -> *mut c_void {
    alloc_owned(&core_scalar::format_integer_radix(unsafe { *value }, radix))
}

/// `v.checked_pow(exp)` — `ok` flag.
fn checked_pow_ok_impl(value: i128, exp: i128, bits: i32, signed: i32) -> bool {
    core_scalar::int_checked_pow_ok(value, exp, bits, signed)
}

/// # Safety
///
/// `value` and `exp` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_checked_pow_ok(
    value: *const i128,
    exp: *const i128,
    bits: i32,
    signed: i32,
) -> bool {
    checked_pow_ok_impl(unsafe { *value }, unsafe { *exp }, bits, signed)
}

/// `v.checked_pow(exp)` value — only read when `ok` is true.
fn checked_pow_value_impl(value: i128, exp: i128, bits: i32, signed: i32) -> i128 {
    core_scalar::int_checked_pow_value(value, exp, bits, signed)
}

/// # Safety
///
/// `out`, `value`, and `exp` must be valid, non-aliasing `i128` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_checked_pow_value(
    out: *mut i128,
    value: *const i128,
    exp: *const i128,
    bits: i32,
    signed: i32,
) {
    unsafe { *out = checked_pow_value_impl(*value, *exp, bits, signed) };
}

/// `IntN.parse(text, radix: n)` — `ok` flag.
///
/// # Safety
///
/// `text` must be a `String` handle produced by this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_parse_radix_ok(
    text: *const c_void,
    radix: i32,
    bits: i32,
    signed: i32,
) -> bool {
    let text = unsafe { borrow(text) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("")
        .trim();
    let radix = radix.clamp(2, 36) as u32;
    let parsed = core_scalar::parse_integer(text, radix, signed != 0);
    checked_ok(parsed, bits, signed)
}

/// `IntN.parse(text, radix: n)` — the wrapped value.
///
/// # Safety
///
/// `out` must be a valid `i128` pointer, and `text` must be a `String`
/// handle produced by this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_int_parse_radix_value(
    out: *mut i128,
    text: *const c_void,
    radix: i32,
    bits: i32,
    signed: i32,
) {
    let text = unsafe { borrow(text) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("")
        .trim();
    let radix = radix.clamp(2, 36) as u32;
    let parsed = core_scalar::parse_integer(text, radix, signed != 0).unwrap_or(0);
    unsafe { *out = normalize(parsed, bits, signed) };
}

/// `FloatN.parse(text)` — the value; only read when
/// `zirk_float_parse_ok` is true.
///
/// # Safety
///
/// `text` must be a `String` handle produced by this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_float_parse_value(text: *const c_void) -> f64 {
    let text = unsafe { borrow(text) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("")
        .trim();
    core_scalar::parse_float(text).unwrap_or(0.0)
}

/// Parses a small format spec and formats `value` accordingly.
///
/// Supported shape: `[0][width][.precision][e|E]`.
/// Examples: `".2"`, `"08.2"`, `"8"`, `"e"`, `"10.4E"`.
#[cfg(test)]
fn format_float(value: f64, spec: &str) -> String {
    let spec = spec.trim();
    let mut chars = spec.chars().peekable();

    let mut zero_pad = false;
    if chars.peek() == Some(&'0') {
        zero_pad = true;
        chars.next();
    }

    let mut width = 0usize;
    while let Some(&c) = chars.peek() {
        if let Some(d) = c.to_digit(10) {
            width = width.saturating_mul(10).saturating_add(d as usize);
            chars.next();
        } else {
            break;
        }
    }

    let width = width.min(core_scalar::MAX_FLOAT_FORMAT_COUNT);
    let mut precision = None::<usize>;
    if chars.peek() == Some(&'.') {
        chars.next();
        let mut p = 0usize;
        while let Some(&c) = chars.peek() {
            if let Some(d) = c.to_digit(10) {
                p = p.saturating_mul(10).saturating_add(d as usize);
                chars.next();
            } else {
                break;
            }
        }
        precision = Some(p.min(core_scalar::MAX_FLOAT_FORMAT_COUNT));
    }

    let mut exp = None::<char>;
    if let Some(&c) = chars.peek()
        && (c == 'e' || c == 'E')
    {
        exp = Some(c);
        chars.next();
    }

    // Ignore trailing characters; they cannot be expressed by Rust's
    // dynamic formatting and are outside the supported subset.
    let _ = chars;

    if zero_pad {
        match (precision, exp) {
            (None, None) => format!("{value:0width$}"),
            (None, Some('e')) => format!("{value:0width$e}"),
            (None, Some('E')) => format!("{value:0width$E}"),
            (None, Some(_)) => unreachable!(),
            (Some(p), None) => format!("{value:0width$.p$}"),
            (Some(p), Some('e')) => format!("{value:0width$.p$e}"),
            (Some(p), Some('E')) => format!("{value:0width$.p$E}"),
            (Some(_), Some(_)) => unreachable!(),
        }
    } else {
        match (precision, exp) {
            (None, None) => format!("{value:width$}"),
            (None, Some('e')) => format!("{value:width$e}"),
            (None, Some('E')) => format!("{value:width$E}"),
            (None, Some(_)) => unreachable!(),
            (Some(p), None) => format!("{value:width$.p$}"),
            (Some(p), Some('e')) => format!("{value:width$.p$e}"),
            (Some(p), Some('E')) => format!("{value:width$.p$E}"),
            (Some(_), Some(_)) => unreachable!(),
        }
    }
}

/// `FloatN.format(spec)` — formats a float according to `spec`.
///
/// # Safety
///
/// `spec` must be a `String` handle produced by this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_float_format(value: f64, spec: *const c_void) -> *mut c_void {
    let spec = unsafe { borrow(spec) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    alloc_owned(&core_scalar::format_float(value, spec))
}

/// Converts the raw bit pattern of an IEEE 754 binary128 (`Float128`)
/// value to the nearest `f64`, entirely in integer arithmetic. This remains
/// the bridge for explicit conversions and legacy scalar helpers; display
/// uses `zirk_float128_to_string` and retains binary128 precision.
#[cfg(test)]
fn f128_bits_to_f64(bits: u128) -> f64 {
    let sign = (bits >> 127) & 1;
    let biased_exp = ((bits >> 112) & 0x7FFF) as i32;
    let frac = bits & ((1u128 << 112) - 1);
    let sign_f = if sign == 1 { -1.0f64 } else { 1.0f64 };

    // Binary128 has 15 exponent bits (bias 16383) and 112 fraction bits;
    // binary64 has 11 exponent bits (bias 1023) and 52 fraction bits.
    if biased_exp == 0x7FFF {
        return if frac == 0 {
            sign_f * f64::INFINITY
        } else {
            f64::NAN
        };
    }

    if biased_exp == 0 {
        // Every binary128 subnormal is far below binary64's smallest
        // subnormal (2^-16494 vs. 2^-1074), so this always underflows.
        return sign_f * 0.0;
    }

    let unbiased_exp = biased_exp - 16383;
    let mut new_exp = unbiased_exp + 1023;

    if new_exp >= 0x7FF {
        return sign_f * f64::INFINITY;
    }

    // Round the 112-bit fraction down to `f64`'s 52 bits, nearest-even.
    const SHIFT: u32 = 112 - 52;
    let mut mantissa = (frac >> SHIFT) as u64;
    let remainder = frac & ((1u128 << SHIFT) - 1);
    let halfway = 1u128 << (SHIFT - 1);
    let round_up = remainder > halfway || (remainder == halfway && (mantissa & 1) == 1);

    if new_exp <= 0 {
        // The result is subnormal (or zero) in `f64`. Shift the implicit
        // leading `1` back in and denormalize by shifting further right.
        if new_exp <= -52 {
            return sign_f * 0.0;
        }
        let full = (1u128 << 112) | frac;
        let extra_shift = (1 - new_exp) as u32;
        let total_shift = SHIFT + extra_shift;
        let denorm_mantissa = (full >> total_shift) as u64;
        let denorm_remainder = full & ((1u128 << total_shift) - 1);
        let denorm_halfway = 1u128 << (total_shift - 1);
        let mut denorm_mantissa = denorm_mantissa;
        if denorm_remainder > denorm_halfway
            || (denorm_remainder == denorm_halfway && (denorm_mantissa & 1) == 1)
        {
            denorm_mantissa += 1;
        }
        let bits64 = ((sign as u64) << 63) | denorm_mantissa;
        return f64::from_bits(bits64);
    }

    if round_up {
        mantissa += 1;
        if mantissa == (1u64 << 52) {
            mantissa = 0;
            new_exp += 1;
            if new_exp >= 0x7FF {
                return sign_f * f64::INFINITY;
            }
        }
    }

    let bits64 = ((sign as u64) << 63) | ((new_exp as u64) << 52) | mantissa;
    f64::from_bits(bits64)
}

/// Converts the bit pattern of `bits` (a `Float128` reinterpreted as
/// `i128`/`u128`, not numerically converted) to the nearest `f64`.
///
/// # Safety
///
/// `bits` must be a valid `i128` pointer holding a `Float128`'s raw bits.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_float128_to_f64(bits: *const i128) -> f64 {
    core_scalar::float128_bits_to_f64(unsafe { *bits } as u128)
}

/// Formats a `Float128` value without narrowing it to `Float64`.
///
/// # Safety
///
/// `bits` must point to the raw `i128` bit pattern of a `Float128` value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_float128_to_string(bits: *const i128) -> *mut c_void {
    let value = zirk_runtime_core::binary_float::Float128::from_bits(unsafe { *bits } as u128);
    match value.to_decimal_string() {
        Ok(text) => alloc_owned(&text),
        Err(error) => alloc_owned(&format!("<invalid Float128: {error:?}>")),
    }
}

/// Formats a binary128 value according to a Zirk float-format specifier.
///
/// # Safety
/// `bits` and `spec` must point to valid runtime values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_float128_format(
    bits: *const i128,
    spec: *const c_void,
) -> *mut c_void {
    let value = zirk_runtime_core::binary_float::Float128::from_bits(unsafe { *bits } as u128);
    let spec = unsafe { borrow(spec) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    match value.format(spec) {
        Ok(text) => alloc_owned(&text),
        Err(error) => alloc_owned(&format!("<invalid Float128: {error:?}>")),
    }
}

/// Encodes `value` as the raw bit pattern of the equivalent IEEE 754
/// binary128 (`Float128`) value — the reverse of
/// [`f128_bits_to_f64`]. Every `f64` value is exactly representable in
/// binary128 (112 fraction bits comfortably holds `f64`'s 52), so this
/// is a widening, not a rounding, conversion — including subnormal `f64`
/// inputs, which are renormalized rather than truncated.
#[cfg(test)]
fn f64_to_f128_bits(value: f64) -> u128 {
    let bits64 = value.to_bits();
    let sign = (bits64 >> 63) & 1;
    let biased_exp64 = ((bits64 >> 52) & 0x7FF) as i64;
    let frac64 = bits64 & ((1u64 << 52) - 1);

    if biased_exp64 == 0x7FF {
        // Inf or NaN.
        let frac128 = (frac64 as u128) << (112 - 52);
        return ((sign as u128) << 127) | (0x7FFFu128 << 112) | frac128;
    }

    if biased_exp64 == 0 {
        if frac64 == 0 {
            return (sign as u128) << 127;
        }
        // A subnormal `f64`: shift its fraction left until the leading
        // bit lands where a normal significand's implicit `1` would be,
        // and fold that shift into the exponent.
        let msb = 63 - frac64.leading_zeros() as i64;
        let shift_amount = 52 - msb;
        let normalized_exp = 1 - 1023 - shift_amount;
        let mantissa = (frac64 << shift_amount) & ((1u64 << 52) - 1);
        let biased_exp128 = (normalized_exp + 16383) as u128;
        let frac128 = (mantissa as u128) << (112 - 52);
        return ((sign as u128) << 127) | (biased_exp128 << 112) | frac128;
    }

    let unbiased_exp = biased_exp64 - 1023;
    let biased_exp128 = (unbiased_exp + 16383) as u128;
    let frac128 = (frac64 as u128) << (112 - 52);
    ((sign as u128) << 127) | (biased_exp128 << 112) | frac128
}

/// The reverse bridge of `zirk_float128_to_f64`: widens `value` to
/// `Float128`'s bit pattern, written through `out` (by pointer, for the
/// same reason every other 128-bit value here crosses this way).
///
/// # Safety
///
/// `out` must be a valid `i128` pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_f64_to_float128(out: *mut i128, value: f64) {
    unsafe { *out = core_scalar::f64_to_float128_bits(value) as i128 };
}

/// Converts an already width-normalized integer bit pattern to binary128.
///
/// # Safety
/// `out` and `value` must point to valid, non-aliasing `i128` slots.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_float128_from_integer(
    out: *mut i128,
    value: *const i128,
    signed: i32,
) {
    let value = unsafe { *value } as u128;
    let result = if signed != 0 {
        zirk_runtime_core::binary_float::Float128::from_i128(value as i128)
    } else {
        zirk_runtime_core::binary_float::Float128::from_u128(value)
    };
    unsafe { *out = result.to_bits() as i128 };
}

/// Performs a binary128 arithmetic operation using pointer-based bits so
/// targets without an LLVM `fp128` ABI do not need compiler runtime symbols.
/// Operation ids are 0 add, 1 subtract, 2 multiply, 3 divide, and 4 remainder.
/// Returns zero on success and one for an invalid operation/result.
///
/// # Safety
/// All pointers must be valid `i128` bit-pattern slots; `out` may alias neither
/// input because the helper writes only after reading both operands.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_float128_binary(
    operation: i32,
    left: *const i128,
    right: *const i128,
    out: *mut i128,
) -> i32 {
    use zirk_runtime_core::binary_float::Float128;
    let left = Float128::from_bits(unsafe { *left } as u128);
    let right = Float128::from_bits(unsafe { *right } as u128);
    let result = match operation {
        0 => left.add(right),
        1 => left.sub(right),
        2 => left.mul(right),
        3 => left.div(right),
        4 => left.rem(right),
        _ => return 1,
    };
    let Ok(result) = result else {
        return 1;
    };
    unsafe { *out = result.to_bits() as i128 };
    0
}

/// Applies an ordered binary128 comparison using pointer-based bit patterns.
/// Predicate ids are 0 equal, 1 not-equal, 2 less, 3 less-or-equal, 4 greater,
/// and 5 greater-or-equal. All ordered predicates are false for NaN.
///
/// # Safety
/// `left` and `right` must point to valid `i128` bit patterns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_float128_compare(
    predicate: i32,
    left: *const i128,
    right: *const i128,
) -> i32 {
    use std::cmp::Ordering;
    use zirk_runtime_core::binary_float::Float128;
    let left = Float128::from_bits(unsafe { *left } as u128);
    let right = Float128::from_bits(unsafe { *right } as u128);
    let Ok(ordering) = left.compare(right) else {
        return 0;
    };
    matches!(
        (predicate, ordering),
        (0, Ordering::Equal)
            | (1, Ordering::Less | Ordering::Greater)
            | (2, Ordering::Less)
            | (3, Ordering::Less | Ordering::Equal)
            | (4, Ordering::Greater)
            | (5, Ordering::Greater | Ordering::Equal)
    ) as i32
}

/// Truncates a binary128 value to an integer while checking the destination
/// width. The returned `u128` is the destination's two's-complement bit
/// pattern for signed values. Returns zero on success and one on overflow or
/// a non-finite source.
///
/// # Safety
/// `bits` and `out` must point to valid, non-aliasing `i128` slots.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_float128_to_integer(
    bits: *const i128,
    out: *mut i128,
    width: i32,
    signed: i32,
) -> i32 {
    let value = zirk_runtime_core::binary_float::Float128::from_bits(unsafe { *bits } as u128);
    let Ok(value) = value.trunc_to_integer_bits(width as u32, signed != 0) else {
        return 1;
    };
    unsafe { *out = value as i128 };
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracted_scalar_formatting_matches_the_native_reference() {
        for (value, radix) in [(0, 10), (-255, 16), (i128::MIN, 36)] {
            assert_eq!(
                to_string_radix_impl(value, radix),
                core_scalar::format_integer_radix(value, radix)
            );
        }
        for (value, spec) in [(1.5, "08.2"), (-12.0, "8"), (1.5e8, ".3e")] {
            assert_eq!(
                format_float(value, spec),
                core_scalar::format_float(value, spec)
            );
        }
        for value in [0.0, -0.0, 1.5, f64::MIN_POSITIVE, f64::INFINITY] {
            assert_eq!(
                f64_to_f128_bits(value),
                core_scalar::f64_to_float128_bits(value)
            );
            assert_eq!(
                f128_bits_to_f64(f64_to_f128_bits(value)).to_bits(),
                core_scalar::float128_bits_to_f64(core_scalar::f64_to_float128_bits(value))
                    .to_bits()
            );
        }
    }

    #[test]
    fn extracted_scalar_parsing_matches_native_width_validation() {
        assert!(checked_ok(
            core_scalar::parse_integer("255", 10, false),
            8,
            0
        ));
        assert!(!checked_ok(
            core_scalar::parse_integer("256", 10, false),
            8,
            0
        ));
        assert_eq!(core_scalar::parse_float("NaN"), None);
        assert_eq!(core_scalar::parse_float(" 1.5 "), Some(1.5));
    }

    #[test]
    fn float128_runtime_formatters_keep_binary128_bits() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();
        let values = [
            zirk_runtime_core::binary_float::Float128::zero(true),
            zirk_runtime_core::binary_float::Float128::from_bits(1),
            zirk_runtime_core::binary_float::Float128::from_bits(1_u128 << 112),
            zirk_runtime_core::binary_float::Float128::from_bits(
                (0x7ffe_u128 << 112) | ((1_u128 << 112) - 1),
            ),
            zirk_runtime_core::binary_float::Float128::from_bits(0x7fff_u128 << 112),
        ];
        for value in values {
            let bits = value.to_bits() as i128;
            let rendered = unsafe { zirk_float128_to_string(&bits) };
            let text = unsafe { (*crate::string::payload_ptr(rendered)).as_str().to_owned() };
            assert_eq!(
                text,
                value.to_decimal_string().unwrap(),
                "runtime rendering for {value:?}"
            );
        }

        let value = zirk_runtime_core::binary_float::Float128::from_decimal("1.23456").unwrap();
        let bits = value.to_bits() as i128;
        let spec = crate::string::alloc_owned(".3");
        let rendered = unsafe { zirk_float128_format(&bits, spec) };
        assert_eq!(
            unsafe { (*crate::string::payload_ptr(rendered)).as_str() },
            "1.235"
        );
        crate::collector::reset_state_for_tests();
    }
}
