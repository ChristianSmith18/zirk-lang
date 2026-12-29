//! The host leaves of `std.system`. None of them identifies the machine, its
//! user or its hardware.

use std::ffi::c_void;

use zirk_runtime_core::platform;

use crate::string::alloc_owned;

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_system_target_os() -> i64 {
    platform::os_code()
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_system_target_arch() -> i64 {
    platform::arch_code()
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_system_target_abi() -> i64 {
    platform::abi_code()
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_system_process_id() -> i64 {
    i64::from(std::process::id())
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_system_available_parallelism() -> i64 {
    std::thread::available_parallelism().map_or(1, |count| count.get() as i64)
}

/// The running program's path, or the empty string.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_system_executable() -> *mut c_void {
    let path = std::env::current_exe().unwrap_or_default();
    alloc_owned(&path.to_string_lossy())
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_system_argument_count() -> i64 {
    std::env::args_os().skip(1).count() as i64
}

/// The argument at `index`, not counting the program's name. Bytes that are
/// not text are replaced.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_system_argument(index: i64) -> *mut c_void {
    let argument = usize::try_from(index)
        .ok()
        .and_then(|index| std::env::args_os().skip(1).nth(index))
        .unwrap_or_default();
    alloc_owned(&argument.to_string_lossy())
}

/// 0 when the current directory can be read as text, 1 when it is unavailable
/// and 2 when it is not text.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_system_current_directory_status() -> i64 {
    match std::env::current_dir() {
        Ok(path) if path.to_str().is_some() => 0,
        Ok(_) => 2,
        Err(_) => 1,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_system_current_directory() -> *mut c_void {
    let path = std::env::current_dir().unwrap_or_default();
    alloc_owned(path.to_str().unwrap_or_default())
}

/// Ends the process without unwinding Zirk frames. Output already written is
/// flushed and a terminal left in raw mode is restored.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_system_exit(code: i32) {
    crate::io::flush_stdout_at_exit();
    crate::terminal::restore_terminal();
    std::process::exit(code);
}

/// The next event of a loop over `shutdown_events`: 2 for an interrupt, 15 for
/// a termination and 0 when the flow has ended. A loop receives one event, so
/// asking after it (`delivered`) releases the task and ends the flow.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn zirk_rt_system_shutdown_signal(delivered: bool) -> i64 {
    if delivered {
        crate::executor::release_shutdown_signal();
        return 0;
    }
    match crate::executor::wait_shutdown_signal() {
        Some(2) => 2,
        Some(_) => 15,
        None => 0,
    }
}

/// A loop over `shutdown_events` was left.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn zirk_rt_system_signal_release() {
    crate::executor::release_shutdown_signal();
}
