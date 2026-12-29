//! The codes `std.system` names platforms with. Compiled into the compiler they
//! describe the host, and compiled into the runtime library the target.

pub const fn os_code() -> i64 {
    if cfg!(target_os = "linux") {
        1
    } else if cfg!(target_os = "macos") {
        2
    } else if cfg!(target_os = "windows") {
        3
    } else if cfg!(target_os = "android") {
        4
    } else if cfg!(target_os = "ios") {
        5
    } else if cfg!(target_os = "freebsd") {
        6
    } else {
        0
    }
}

pub const fn arch_code() -> i64 {
    if cfg!(target_arch = "x86_64") {
        1
    } else if cfg!(target_arch = "aarch64") {
        2
    } else if cfg!(target_arch = "wasm32") {
        3
    } else {
        0
    }
}

pub const fn abi_code() -> i64 {
    if cfg!(target_env = "gnu") {
        1
    } else if cfg!(target_env = "musl") {
        2
    } else if cfg!(target_env = "msvc") {
        3
    } else {
        0
    }
}
