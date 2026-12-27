//! The interpreter's side of `zirk_runtime_core::temporal_library`.

use zirk_runtime_core::temporal as tmp;
use zirk_runtime_core::temporal_library as library;
use zirk_runtime_core::temporal_library::CivilKind;

use super::*;

/// Whether `name` is one of the operations this module runs.
pub(super) fn is_temporal_library_extern(name: &str) -> bool {
    name == "zirk_rt_temporal_name"
        || name.starts_with("zirk_rt_period_combine_")
        || name.starts_with("zirk_rt_period_scale_")
        || name.starts_with("zirk_rt_period_duration_")
        || name.starts_with("zirk_rt_zoned_datetime_change_")
        || name.starts_with("zirk_rt_zoned_datetime_format_locale_")
        || name.starts_with("zirk_rt_date_month_name_")
        || name == "zirk_rt_period_add_date_strict_ok"
        || name.contains("_parse_pattern_")
}

impl Interpreter<'_> {
    pub(super) fn execute_temporal_library_intrinsic(
        &mut self,
        name: &str,
        arguments: &[Value],
        ty: IrType,
    ) -> Result<Value, ExecutionFault> {
        let int64 = |index: usize| self.integer_from_value(arguments.get(index));
        let int32 = |index: usize| self.i32_argument(arguments.get(index));
        let wide = |index: usize| self.int128_argument(arguments.get(index));
        let text = |index: usize| self.text_argument(arguments.get(index));
        let int = |value: i128| self.int_result(value, ty, name);
        let boolean = |value: bool| Ok(Value::Boolean(value));

        let owned: String = match name {
            "zirk_rt_temporal_name" => library::temporal_name(int32(0)?, int32(1)?).to_string(),
            "zirk_rt_period_combine_ok" | "zirk_rt_period_combine_value" => {
                let subtract = matches!(arguments.get(2), Some(Value::Boolean(true)));
                let result = library::period_combine(wide(0)?, wide(1)?, subtract);
                return if name.ends_with("_ok") {
                    boolean(result.is_some())
                } else {
                    int(result.unwrap_or(0))
                };
            }
            "zirk_rt_period_scale_ok" | "zirk_rt_period_scale_value" => {
                let result = library::period_scale(wide(0)?, int64(1)?);
                return if name.ends_with("_ok") {
                    boolean(result.is_some())
                } else {
                    int(result.unwrap_or(0))
                };
            }
            "zirk_rt_period_add_date_strict_ok" => {
                return boolean(library::add_period_days_strict(int64(0)?, wide(1)?).is_some());
            }
            "zirk_rt_period_duration_error_kind" | "zirk_rt_period_duration_value" => {
                let result =
                    library::period_duration(wide(0)?, wide(1)?, &text(2)?, &text(3)?, &text(4)?);
                return int(if name.ends_with("_kind") {
                    result.err().map_or(0, |error| error.stable_code()).into()
                } else {
                    result.unwrap_or(0).into()
                });
            }
            "zirk_rt_zoned_datetime_change_error_kind" | "zirk_rt_zoned_datetime_change_value" => {
                let result =
                    library::zoned_change(&text(0)?, int32(1)?, wide(2)?, &text(3)?, &text(4)?);
                if name.ends_with("_kind") {
                    return int(result.err().map_or(0, |error| error.stable_code()).into());
                }
                result
                    .map(|value| value.encode_runtime_value())
                    .unwrap_or_default()
            }
            "zirk_rt_zoned_datetime_format_locale_ok"
            | "zirk_rt_zoned_datetime_format_locale_value" => {
                let result = library::zoned_format_locale(&text(0)?, &text(1)?, &text(2)?);
                if name.ends_with("_ok") {
                    return boolean(result.is_ok());
                }
                result.unwrap_or_default()
            }
            "zirk_rt_date_month_name_ok" | "zirk_rt_date_month_name_value" => {
                let (_, month, _) = tmp::civil_from_days(int64(0)?);
                let result = zirk_runtime_core::locale::month_name(month as u8, &text(1)?);
                if name.ends_with("_ok") {
                    return boolean(result.is_ok());
                }
                result.unwrap_or_default()
            }
            _ => {
                let kind = if name.starts_with("zirk_rt_datetime_") {
                    CivilKind::DateTime
                } else if name.starts_with("zirk_rt_date_") {
                    CivilKind::Date
                } else {
                    CivilKind::Time
                };
                let result = library::parse_pattern(&text(0)?, &text(1)?, kind);
                return if name.ends_with("_ok") {
                    boolean(result.is_some())
                } else {
                    int(result.unwrap_or(0))
                };
            }
        };
        self.allocate_string(owned).map(Value::Heap)
    }
}
