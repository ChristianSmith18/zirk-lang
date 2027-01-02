//! The `zirk-cli` library: common code for the `zirk` and `zirk-check`
//! executables.
//!
//! The frontend (lex, parse, resolve, check) is always available. The backend
//! driver (lower, emit, link) is only compiled when the `backend` feature is
//! enabled.

/// What `--version` reports: the version, and the commit it was built from.
pub const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (commit ",
    env!("ZIRK_COMMIT"),
    ", ",
    env!("ZIRK_COMMIT_DATE"),
    ")"
);

#[cfg(not(target_arch = "wasm32"))]
pub mod approvals;
pub mod build_record;
pub mod bundled;
#[cfg(feature = "backend")]
mod c_library;
#[cfg(feature = "backend")]
mod c_object;
mod c_sources;
pub mod codes;
mod contract_providers;
#[cfg(feature = "backend")]
mod cross;
pub mod dependencies;
pub mod doc;
pub mod format;
pub mod framework_openapi;
mod framework_routes;
pub mod frontend;
pub mod initializer;
pub mod lint;
mod manifest_edit;
mod manifest_parser;
pub mod modules;
mod own_files;
pub mod packages;
mod portable_decorators;
#[path = "../../zirk-runtime/src/private_storage.rs"]
mod private_storage;
#[cfg(not(target_arch = "wasm32"))]
pub mod program_approvals;
pub mod project;
pub mod query;
pub mod registry;
mod registry_http;
#[cfg(all(feature = "backend", unix))]
mod replace;
pub mod scaffold;
mod used_library;
pub mod zpkg;

#[cfg(all(feature = "backend", unix))]
pub mod bench_command;
#[cfg(feature = "backend")]
pub mod driver;
#[cfg(feature = "backend")]
mod link_needs;
#[cfg(all(feature = "backend", unix))]
pub mod loaded;
#[cfg(feature = "backend")]
mod package_shapes;
#[cfg(feature = "backend")]
mod patch;
#[cfg(feature = "backend")]
mod precompiled;
#[cfg(feature = "backend")]
mod program_types;
#[cfg(feature = "backend")]
pub mod reuse;
#[cfg(all(feature = "backend", unix))]
mod test_child;
#[cfg(all(feature = "backend", unix))]
pub mod test_command;
#[cfg(all(feature = "backend", unix))]
mod test_report;
#[cfg(all(feature = "backend", unix))]
mod test_snapshot;
#[cfg(all(feature = "backend", unix))]
pub mod watch;

/// Stack for a thread that compiles. What walks a program is recursive, and
/// this holds a chain of `zirk_parser::MAX_CHAIN_LINKS` operators, in an
/// unoptimized build too. Only the pages a program reaches are committed.
pub const COMPILER_STACK_BYTES: usize = 256 << 20;

/// Runs `work` on a thread with the compiler's stack and returns what it
/// returned.
pub fn on_compiler_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(COMPILER_STACK_BYTES)
            .spawn_scoped(scope, work)
            .expect("start the compiler thread")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}
