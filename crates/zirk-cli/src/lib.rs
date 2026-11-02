//! The `zirk-cli` library: common code for the `zirk` and `zirk-check`
//! executables.
//!
//! The frontend (lex, parse, resolve, check) is always available. The backend
//! driver (lower, emit, link) is only compiled when the `backend` feature is
//! enabled.

#[cfg(not(target_arch = "wasm32"))]
pub mod approvals;
pub mod codes;
pub mod format;
pub mod frontend;
pub mod initializer;
mod manifest_parser;
pub mod modules;
pub mod packages;
pub mod project;
pub mod registry;
mod registry_http;
pub mod zpkg;

#[cfg(feature = "backend")]
pub mod driver;
