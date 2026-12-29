//! The runtime functions behind the private leaves of `std.process`.

use super::*;

pub(super) fn externs() -> impl Iterator<Item = ExternFn> {
    let int = IrType::Int(IntWidth::I64);
    let string = IrType::String;
    let flag = IrType::Boolean;
    let none = IrType::Void;
    [
        ("zirk_rt_process_command", vec![string], int),
        ("zirk_rt_process_argument", vec![int, string], none),
        ("zirk_rt_process_variable", vec![int, string, string], none),
        ("zirk_rt_process_directory", vec![int, string], none),
        (
            "zirk_rt_process_options",
            vec![int, int, int, flag, flag],
            none,
        ),
        ("zirk_rt_process_start", vec![int], int),
        ("zirk_rt_process_poll", vec![int], int),
        ("zirk_rt_process_exit_code", vec![int], int),
        ("zirk_rt_process_signal", vec![int], int),
        ("zirk_rt_process_output_length", vec![int, int], int),
        (
            "zirk_rt_process_output_byte",
            vec![int, int, int],
            IrType::Int(IntWidth::U8),
        ),
        ("zirk_rt_process_output_is_text", vec![int, int], flag),
        ("zirk_rt_process_output_text", vec![int, int], string),
        ("zirk_rt_process_send", vec![int, flag], int),
        ("zirk_rt_process_release", vec![int], none),
    ]
    .into_iter()
    .map(|(name, params, return_type)| ExternFn {
        name: name.to_string(),
        params,
        return_type,
    })
}
