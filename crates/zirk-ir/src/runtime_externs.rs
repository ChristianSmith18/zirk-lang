//! The runtime symbols lowering declares as externs.
//!
//! A serialized module does not say which of its externs the compiler added, so
//! a consumer of a precompiled package decides from this list: every other
//! extern is native code the package brought.

/// Sorted. The native-call consent check is not listed: only the consumer may
/// add it.
const RUNTIME_EXTERNS: &[&str] = &[
    "zirk_char_ascii_code",
    "zirk_char_byte_length",
    "zirk_char_bytes",
    "zirk_char_codepoint_count",
    "zirk_char_codepoints",
    "zirk_char_is_alphabetic",
    "zirk_char_is_alphanumeric",
    "zirk_char_is_ascii",
    "zirk_char_is_digit",
    "zirk_char_is_letter",
    "zirk_char_is_lowercase",
    "zirk_char_is_numeric",
    "zirk_char_is_uppercase",
    "zirk_char_is_whitespace",
    "zirk_char_normalize",
    "zirk_char_to_lowercase",
    "zirk_char_to_uppercase",
    "zirk_duration_abs",
    "zirk_duration_ceil",
    "zirk_duration_days",
    "zirk_duration_floor",
    "zirk_duration_format",
    "zirk_duration_hours",
    "zirk_duration_humanize",
    "zirk_duration_microseconds",
    "zirk_duration_milliseconds",
    "zirk_duration_minutes",
    "zirk_duration_nanoseconds",
    "zirk_duration_round",
    "zirk_duration_seconds",
    "zirk_duration_sign",
    "zirk_duration_to_iso_string",
    "zirk_duration_total_days",
    "zirk_duration_total_hours",
    "zirk_duration_total_microseconds",
    "zirk_duration_total_milliseconds",
    "zirk_duration_total_minutes",
    "zirk_duration_total_nanoseconds",
    "zirk_duration_total_seconds",
    "zirk_duration_total_weeks",
    "zirk_duration_truncate",
    "zirk_duration_whole_days",
    "zirk_duration_whole_hours",
    "zirk_duration_whole_microseconds",
    "zirk_duration_whole_milliseconds",
    "zirk_duration_whole_minutes",
    "zirk_duration_whole_nanoseconds",
    "zirk_duration_whole_seconds",
    "zirk_duration_whole_weeks",
    "zirk_float_abs",
    "zirk_float_ceil",
    "zirk_float_clamp",
    "zirk_float_floor",
    "zirk_float_format",
    "zirk_float_fraction",
    "zirk_float_is_finite",
    "zirk_float_is_infinite",
    "zirk_float_is_negative",
    "zirk_float_is_zero",
    "zirk_float_max",
    "zirk_float_min",
    "zirk_float_parse_ok",
    "zirk_float_parse_value",
    "zirk_float_pow",
    "zirk_float_powf",
    "zirk_float_round",
    "zirk_float_sign",
    "zirk_float_sqrt",
    "zirk_float_truncate",
    "zirk_int_abs",
    "zirk_int_bit_count",
    "zirk_int_checked_add_ok",
    "zirk_int_checked_add_value",
    "zirk_int_checked_div_ok",
    "zirk_int_checked_div_value",
    "zirk_int_checked_mul_ok",
    "zirk_int_checked_mul_value",
    "zirk_int_checked_pow_ok",
    "zirk_int_checked_pow_value",
    "zirk_int_checked_rem_ok",
    "zirk_int_checked_rem_value",
    "zirk_int_checked_sub_ok",
    "zirk_int_checked_sub_value",
    "zirk_int_clamp",
    "zirk_int_is_even",
    "zirk_int_is_odd",
    "zirk_int_is_zero",
    "zirk_int_leading_zeros",
    "zirk_int_max",
    "zirk_int_min",
    "zirk_int_parse_ok",
    "zirk_int_parse_radix_ok",
    "zirk_int_parse_radix_value",
    "zirk_int_parse_value",
    "zirk_int_rotate_left",
    "zirk_int_rotate_right",
    "zirk_int_saturating_add",
    "zirk_int_saturating_mul",
    "zirk_int_saturating_sub",
    "zirk_int_sign",
    "zirk_int_to_string_radix",
    "zirk_int_trailing_zeros",
    "zirk_int_wrapping_add",
    "zirk_int_wrapping_mul",
    "zirk_int_wrapping_sub",
    "zirk_range_contains",
    "zirk_range_element_at",
    "zirk_range_end",
    "zirk_range_inclusive",
    "zirk_range_length",
    "zirk_range_new",
    "zirk_range_slice",
    "zirk_range_start",
    "zirk_range_step",
    "zirk_range_to_string",
    "zirk_regex_find",
    "zirk_regex_find_all",
    "zirk_regex_from_pattern",
    "zirk_regex_is_match",
    "zirk_regex_is_valid_pattern",
    "zirk_regex_match_group_name",
    "zirk_regex_match_group_pos",
    "zirk_regex_replace",
    "zirk_regex_split",
    "zirk_regex_to_string",
    "zirk_rt_array_from_list",
    "zirk_rt_atomic_compare_exchange",
    "zirk_rt_atomic_exchange",
    "zirk_rt_atomic_fetch_add",
    "zirk_rt_atomic_fetch_sub",
    "zirk_rt_atomic_free",
    "zirk_rt_atomic_load",
    "zirk_rt_atomic_managed_compare_exchange",
    "zirk_rt_atomic_managed_exchange",
    "zirk_rt_atomic_managed_exchange_ordered",
    "zirk_rt_atomic_managed_fetch_add",
    "zirk_rt_atomic_managed_fetch_add_ordered",
    "zirk_rt_atomic_managed_fetch_sub",
    "zirk_rt_atomic_managed_fetch_sub_ordered",
    "zirk_rt_atomic_managed_load",
    "zirk_rt_atomic_managed_load_ordered",
    "zirk_rt_atomic_managed_new",
    "zirk_rt_atomic_managed_store",
    "zirk_rt_atomic_managed_store_ordered",
    "zirk_rt_atomic_new",
    "zirk_rt_atomic_store",
    "zirk_rt_bench_batch",
    "zirk_rt_date_day",
    "zirk_rt_date_day_of_week",
    "zirk_rt_date_day_of_year",
    "zirk_rt_date_days",
    "zirk_rt_date_days_in_month",
    "zirk_rt_date_days_in_year",
    "zirk_rt_date_end_of_ok",
    "zirk_rt_date_end_of_value",
    "zirk_rt_date_format",
    "zirk_rt_date_format_locale_ok",
    "zirk_rt_date_format_locale_value",
    "zirk_rt_date_is_leap",
    "zirk_rt_date_is_valid",
    "zirk_rt_date_month",
    "zirk_rt_date_month_name_ok",
    "zirk_rt_date_month_name_value",
    "zirk_rt_date_parse_locale_error_kind",
    "zirk_rt_date_parse_locale_ok",
    "zirk_rt_date_parse_locale_value",
    "zirk_rt_date_parse_ok",
    "zirk_rt_date_parse_pattern_ok",
    "zirk_rt_date_parse_pattern_value",
    "zirk_rt_date_parse_value",
    "zirk_rt_date_quarter",
    "zirk_rt_date_start_of_ok",
    "zirk_rt_date_start_of_value",
    "zirk_rt_date_to_string",
    "zirk_rt_date_today",
    "zirk_rt_date_week_of_year",
    "zirk_rt_date_year",
    "zirk_rt_datetime_days",
    "zirk_rt_datetime_end_of_ok",
    "zirk_rt_datetime_end_of_value",
    "zirk_rt_datetime_format",
    "zirk_rt_datetime_format_locale_in_zone_ok",
    "zirk_rt_datetime_format_locale_in_zone_value",
    "zirk_rt_datetime_format_locale_ok",
    "zirk_rt_datetime_format_locale_value",
    "zirk_rt_datetime_in_zone_error_kind",
    "zirk_rt_datetime_in_zone_ok",
    "zirk_rt_datetime_in_zone_value",
    "zirk_rt_datetime_nanos",
    "zirk_rt_datetime_new",
    "zirk_rt_datetime_now_local",
    "zirk_rt_datetime_now_utc",
    "zirk_rt_datetime_parse_locale_error_kind",
    "zirk_rt_datetime_parse_locale_ok",
    "zirk_rt_datetime_parse_locale_value",
    "zirk_rt_datetime_parse_ok",
    "zirk_rt_datetime_parse_pattern_ok",
    "zirk_rt_datetime_parse_pattern_value",
    "zirk_rt_datetime_parse_value",
    "zirk_rt_datetime_start_of_ok",
    "zirk_rt_datetime_start_of_value",
    "zirk_rt_datetime_to_string",
    "zirk_rt_decimal_abs",
    "zirk_rt_decimal_add",
    "zirk_rt_decimal_ceil",
    "zirk_rt_decimal_clamp",
    "zirk_rt_decimal_cmp",
    "zirk_rt_decimal_div",
    "zirk_rt_decimal_div_ex",
    "zirk_rt_decimal_floor",
    "zirk_rt_decimal_fraction",
    "zirk_rt_decimal_from_f64",
    "zirk_rt_decimal_from_i128",
    "zirk_rt_decimal_from_literal",
    "zirk_rt_decimal_is_integer",
    "zirk_rt_decimal_is_negative",
    "zirk_rt_decimal_is_zero",
    "zirk_rt_decimal_max",
    "zirk_rt_decimal_min",
    "zirk_rt_decimal_mul",
    "zirk_rt_decimal_neg",
    "zirk_rt_decimal_parse_ok",
    "zirk_rt_decimal_parse_value",
    "zirk_rt_decimal_pow",
    "zirk_rt_decimal_pow_i",
    "zirk_rt_decimal_rem",
    "zirk_rt_decimal_round",
    "zirk_rt_decimal_scale",
    "zirk_rt_decimal_sign",
    "zirk_rt_decimal_sqrt",
    "zirk_rt_decimal_sub",
    "zirk_rt_decimal_to_f64",
    "zirk_rt_decimal_to_i128_checked",
    "zirk_rt_decimal_truncate",
    "zirk_rt_duration_components_ok",
    "zirk_rt_duration_components_value",
    "zirk_rt_duration_div_duration",
    "zirk_rt_duration_div_f64",
    "zirk_rt_duration_humanize_locale_ok",
    "zirk_rt_duration_humanize_locale_value",
    "zirk_rt_duration_mul_f64",
    "zirk_rt_duration_parse_ok",
    "zirk_rt_duration_parse_value",
    "zirk_rt_duration_to_string",
    "zirk_rt_dynamic_to_string",
    "zirk_rt_insertion_outside",
    "zirk_rt_instant_from_unix_milliseconds_ok",
    "zirk_rt_instant_from_unix_milliseconds_value",
    "zirk_rt_instant_from_unix_nanoseconds_ok",
    "zirk_rt_instant_from_unix_nanoseconds_value",
    "zirk_rt_instant_from_unix_seconds_ok",
    "zirk_rt_instant_from_unix_seconds_value",
    "zirk_rt_instant_now",
    "zirk_rt_instant_parse_ok",
    "zirk_rt_instant_parse_value",
    "zirk_rt_instant_to_string",
    "zirk_rt_instant_unix_milliseconds",
    "zirk_rt_instant_unix_seconds",
    "zirk_rt_journal_record_string_backing",
    "zirk_rt_local_offset_seconds",
    "zirk_rt_map_sorted_keys",
    "zirk_rt_monotonic_nanos",
    "zirk_rt_object_to_string",
    "zirk_rt_period_add_date_ok",
    "zirk_rt_period_add_date_strict_ok",
    "zirk_rt_period_add_date_value",
    "zirk_rt_period_add_datetime_ok",
    "zirk_rt_period_add_datetime_value",
    "zirk_rt_period_combine_ok",
    "zirk_rt_period_combine_value",
    "zirk_rt_period_component",
    "zirk_rt_period_duration_error_kind",
    "zirk_rt_period_duration_value",
    "zirk_rt_period_new",
    "zirk_rt_period_parse_ok",
    "zirk_rt_period_parse_value",
    "zirk_rt_period_scale_ok",
    "zirk_rt_period_scale_value",
    "zirk_rt_period_to_string",
    "zirk_rt_process_argument",
    "zirk_rt_process_command",
    "zirk_rt_process_directory",
    "zirk_rt_process_exit_code",
    "zirk_rt_process_options",
    "zirk_rt_process_output_byte",
    "zirk_rt_process_output_is_text",
    "zirk_rt_process_output_length",
    "zirk_rt_process_output_text",
    "zirk_rt_process_poll",
    "zirk_rt_process_release",
    "zirk_rt_process_send",
    "zirk_rt_process_signal",
    "zirk_rt_process_start",
    "zirk_rt_process_variable",
    "zirk_rt_render_path_contains",
    "zirk_rt_render_path_extend",
    "zirk_rt_route_ended",
    "zirk_rt_route_in_program",
    "zirk_rt_route_pattern",
    "zirk_rt_route_place",
    "zirk_rt_route_place_in_program",
    "zirk_rt_route_started",
    "zirk_rt_server_is_shared",
    "zirk_rt_set_sorted_elements",
    "zirk_rt_slice_outside",
    "zirk_rt_system_argument",
    "zirk_rt_system_argument_count",
    "zirk_rt_system_available_parallelism",
    "zirk_rt_system_current_directory",
    "zirk_rt_system_current_directory_status",
    "zirk_rt_system_executable",
    "zirk_rt_system_exit",
    "zirk_rt_system_process_id",
    "zirk_rt_system_shutdown_signal",
    "zirk_rt_system_signal_release",
    "zirk_rt_system_target_abi",
    "zirk_rt_system_target_arch",
    "zirk_rt_system_target_os",
    "zirk_rt_temporal_name",
    "zirk_rt_test_event",
    "zirk_rt_test_init",
    "zirk_rt_test_next",
    "zirk_rt_test_snapshot",
    "zirk_rt_time_add_nanos",
    "zirk_rt_time_diff",
    "zirk_rt_time_end_of_ok",
    "zirk_rt_time_end_of_value",
    "zirk_rt_time_format",
    "zirk_rt_time_format_locale_ok",
    "zirk_rt_time_format_locale_value",
    "zirk_rt_time_hour",
    "zirk_rt_time_is_valid",
    "zirk_rt_time_minute",
    "zirk_rt_time_nanos",
    "zirk_rt_time_nanosecond",
    "zirk_rt_time_now_local",
    "zirk_rt_time_now_utc",
    "zirk_rt_time_parse_locale_error_kind",
    "zirk_rt_time_parse_locale_ok",
    "zirk_rt_time_parse_locale_value",
    "zirk_rt_time_parse_ok",
    "zirk_rt_time_parse_pattern_ok",
    "zirk_rt_time_parse_pattern_value",
    "zirk_rt_time_parse_value",
    "zirk_rt_time_second",
    "zirk_rt_time_start_of_ok",
    "zirk_rt_time_start_of_value",
    "zirk_rt_time_to_string",
    "zirk_rt_timer_epoch",
    "zirk_rt_timer_park",
    "zirk_rt_timer_wake",
    "zirk_rt_timeshift_apply_ok",
    "zirk_rt_timeshift_apply_value",
    "zirk_rt_timeshift_calendar_ok",
    "zirk_rt_timeshift_calendar_value",
    "zirk_rt_timeshift_clock",
    "zirk_rt_timeshift_day_offset",
    "zirk_rt_timeshift_duration",
    "zirk_rt_timeshift_gap_policy",
    "zirk_rt_timeshift_is_clock",
    "zirk_rt_timeshift_kind",
    "zirk_rt_timeshift_overlap_policy",
    "zirk_rt_timeshift_period_component",
    "zirk_rt_timeshift_time",
    "zirk_rt_timeshift_to_string",
    "zirk_rt_timezone_abbreviation",
    "zirk_rt_timezone_database_version",
    "zirk_rt_timezone_is_dst",
    "zirk_rt_timezone_local_datetime",
    "zirk_rt_timezone_offset_seconds",
    "zirk_rt_timezone_parse_error_kind",
    "zirk_rt_timezone_parse_ok",
    "zirk_rt_timezone_parse_value",
    "zirk_rt_timezone_system_ok",
    "zirk_rt_timezone_system_value",
    "zirk_rt_zoned_datetime_abbreviation",
    "zirk_rt_zoned_datetime_change_error_kind",
    "zirk_rt_zoned_datetime_change_value",
    "zirk_rt_zoned_datetime_format_locale_ok",
    "zirk_rt_zoned_datetime_format_locale_value",
    "zirk_rt_zoned_datetime_from_instant",
    "zirk_rt_zoned_datetime_instant",
    "zirk_rt_zoned_datetime_is_dst",
    "zirk_rt_zoned_datetime_local_datetime",
    "zirk_rt_zoned_datetime_offset_seconds",
    "zirk_rt_zoned_datetime_parse_ok",
    "zirk_rt_zoned_datetime_parse_value",
    "zirk_rt_zoned_datetime_to_string",
    "zirk_rt_zoned_datetime_with_zone",
    "zirk_rt_zoned_datetime_zone",
    "zirk_str_byte_array",
    "zirk_str_byte_length",
    "zirk_str_bytes",
    "zirk_str_chars",
    "zirk_str_clone",
    "zirk_str_codepoints",
    "zirk_str_contains",
    "zirk_str_ends_with",
    "zirk_str_find",
    "zirk_str_from_decimal",
    "zirk_str_is_empty",
    "zirk_str_length",
    "zirk_str_lines",
    "zirk_str_normalize",
    "zirk_str_replace",
    "zirk_str_search",
    "zirk_str_set",
    "zirk_str_slice",
    "zirk_str_slice_outside",
    "zirk_str_split",
    "zirk_str_split_whitespace",
    "zirk_str_starts_with",
    "zirk_str_substring",
    "zirk_str_to_lowercase",
    "zirk_str_to_uppercase",
    "zirk_str_trim",
    "zirk_str_trim_end",
    "zirk_str_trim_start",
];

/// Whether `name` is an extern the compiler itself declares.
pub fn is_runtime_extern(name: &str) -> bool {
    RUNTIME_EXTERNS.binary_search(&name).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    #[test]
    fn the_list_is_sorted_as_its_lookup_needs() {
        assert!(RUNTIME_EXTERNS.is_sorted_by(|a, b| a < b));
    }

    /// Runtime functions whose names a `format!` in lowering also spells, but
    /// that are not externs: code generation calls them itself. The native-call
    /// check is here because only the consumer may add it.
    const NOT_DECLARED_BY_LOWERING: &[&str] = &[
        "zirk_rt_json_tape_value",
        "zirk_rt_json_write_value",
        "zirk_rt_list_remove_value",
        "zirk_rt_native_call_check",
        "zirk_rt_native_library_check",
        "zirk_str_compare",
        "zirk_str_concat",
        "zirk_str_concat_many",
        "zirk_str_eq",
        "zirk_str_frame_concat",
        "zirk_str_frame_concat_many",
        "zirk_str_frame_from_i64",
        "zirk_str_frame_from_u64",
        "zirk_str_from_bool",
        "zirk_str_from_f32",
        "zirk_str_from_f64",
        "zirk_str_from_i128",
        "zirk_str_from_i16",
        "zirk_str_from_i32",
        "zirk_str_from_i64",
        "zirk_str_from_i8",
        "zirk_str_from_u128",
        "zirk_str_from_u16",
        "zirk_str_from_u32",
        "zirk_str_from_u64",
        "zirk_str_from_u8",
        "zirk_str_from_utf8",
        "zirk_str_grapheme_len_at",
        "zirk_str_grapheme_offset",
        "zirk_str_grapheme_slice",
        "zirk_str_hash",
        "zirk_str_is_ascii",
        "zirk_str_repeat",
    ];

    /// Externs that code generation replaces with an intrinsic, so the runtime
    /// exports no function for them.
    const WITHOUT_AN_EXPORT: &[&str] = &["zirk_float_powf"];

    fn sources(directory: &Path, found: &mut Vec<(PathBuf, String)>) {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                found.push((path, text));
            }
        }
    }

    /// Whether `name` is what `template` formats, each `{..}` standing for at
    /// least one character.
    fn formats(template: &str, name: &str) -> bool {
        let Some((head, rest)) = template.split_once('{') else {
            return template == name;
        };
        let tail = rest.split_once('}').map_or("", |(_, tail)| tail);
        name.strip_prefix(head)
            .is_some_and(|name| (1..=name.len()).any(|taken| formats(tail, &name[taken..])))
    }

    /// Every symbol lowering can spell, against every function the runtime has.
    #[test]
    fn every_runtime_symbol_lowering_can_emit_is_listed() {
        assert!(RUNTIME_EXTERNS.is_sorted());
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut runtime = Vec::new();
        sources(&crates.join("zirk-runtime/src"), &mut runtime);
        sources(&crates.join("zirk-runtime-core/src"), &mut runtime);
        let exported: BTreeSet<&str> = runtime
            .iter()
            .flat_map(|(_, text)| text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_'))
            .filter(|word| word.starts_with("zirk_") && !word.ends_with('_'))
            .collect();

        let mut lowering = Vec::new();
        sources(&crates.join("zirk-ir/src"), &mut lowering);
        let spelled: Vec<&str> = lowering
            .iter()
            .filter(|(path, _)| !path.ends_with("runtime_externs.rs"))
            .flat_map(|(_, text)| text.split('"').skip(1))
            .filter(|text| text.starts_with("zirk_"))
            .filter(|text| {
                text.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_{}".contains(&b))
            })
            .collect();
        // A temporal member is named once and declared as `_ok` and `_value`.
        let emits = |name: &str| {
            spelled.iter().any(|text| {
                formats(text, name)
                    || ["_ok", "_value"]
                        .iter()
                        .any(|suffix| name.strip_suffix(suffix) == Some(*text))
            })
        };

        for name in &exported {
            assert!(
                !emits(name) || NOT_DECLARED_BY_LOWERING.contains(name) || is_runtime_extern(name),
                "`{name}` is missing from RUNTIME_EXTERNS"
            );
        }
        for name in RUNTIME_EXTERNS {
            assert!(
                exported.contains(name) || WITHOUT_AN_EXPORT.contains(name),
                "the runtime has no `{name}`"
            );
            assert!(emits(name), "lowering never names `{name}`");
        }
        for name in WITHOUT_AN_EXPORT {
            assert!(
                is_runtime_extern(name),
                "`{name}` is missing from RUNTIME_EXTERNS"
            );
        }
    }
}
