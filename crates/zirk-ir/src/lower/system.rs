//! The runtime functions behind the private leaves of `std.system`.

use super::*;

pub(super) fn externs() -> impl Iterator<Item = ExternFn> {
    let int = IrType::Int(IntWidth::I64);
    let string = IrType::String;
    [
        ("zirk_rt_system_target_os", vec![], int),
        ("zirk_rt_system_target_arch", vec![], int),
        ("zirk_rt_system_target_abi", vec![], int),
        ("zirk_rt_system_process_id", vec![], int),
        ("zirk_rt_system_available_parallelism", vec![], int),
        ("zirk_rt_system_executable", vec![], string),
        ("zirk_rt_system_argument_count", vec![], int),
        ("zirk_rt_system_argument", vec![int], string),
        ("zirk_rt_system_current_directory_status", vec![], int),
        ("zirk_rt_system_current_directory", vec![], string),
        ("zirk_rt_system_shutdown_signal", vec![IrType::Boolean], int),
        ("zirk_rt_system_signal_release", vec![], IrType::Void),
        (
            "zirk_rt_system_exit",
            vec![IrType::Int(IntWidth::I32)],
            IrType::Void,
        ),
    ]
    .into_iter()
    .map(|(name, params, return_type)| ExternFn {
        name: name.to_string(),
        params,
        return_type,
    })
}
