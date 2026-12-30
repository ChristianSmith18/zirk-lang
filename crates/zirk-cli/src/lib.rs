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
pub mod codes;
pub mod component_templates;
pub mod dependencies;
pub mod doc;
pub mod format;
pub mod framework_openapi;
pub mod frontend;
#[cfg(feature = "backend")]
pub mod generator;
pub mod initializer;
pub mod lint;
mod manifest_edit;
mod manifest_parser;
pub mod modules;
pub mod packages;
#[path = "../../zirk-runtime/src/private_storage.rs"]
mod private_storage;
pub mod project;
pub mod query;
pub mod registry;
mod registry_http;
pub mod scaffold;
pub mod zpkg;

#[cfg(all(feature = "backend", unix))]
pub mod bench_command;
#[cfg(feature = "backend")]
pub mod driver;
#[cfg(feature = "backend")]
mod precompiled;
#[cfg(all(feature = "backend", unix))]
mod test_child;
#[cfg(all(feature = "backend", unix))]
pub mod test_command;
#[cfg(all(feature = "backend", unix))]
mod test_report;
#[cfg(all(feature = "backend", unix))]
mod test_snapshot;
