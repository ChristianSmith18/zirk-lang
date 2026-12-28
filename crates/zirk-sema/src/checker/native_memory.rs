//! What native access may name, and the authority for a package's raw memory
//! operations.
//!
//! An operation that reads, writes, or forms a `Pointer<T>` can reach anything
//! the process can, so a package announces it and is consented to exactly as
//! for an `extern` call.

use super::*;

impl Checker<'_> {
    /// Keeps the runtime's symbols for the runtime: each has one signature,
    /// which the compiler relies on wherever it calls it.
    pub(super) fn reject_runtime_symbol(&mut self, name: &Ident) {
        if name.name.starts_with("zirk_") {
            self.error(
                codes::RESERVED_NATIVE_SYMBOL,
                name.span,
                format!("`{}` is a symbol of the Zirk runtime", name.name),
                "names that begin with `zirk_` belong to the runtime",
                Some("give the native function a name of its own".into()),
            );
        }
    }

    /// Requires `native.call` of the package that wrote the operation at
    /// `span`, and records the consent check a dependency's operation needs.
    pub(super) fn require_native_memory(&mut self, span: Span, what: &str) {
        if let Some(package) = self.package_without_native_call(span.file) {
            self.error(
                codes::NATIVE_CALL_UNDECLARED,
                span,
                format!("{package} uses {what} without requiring `native.call`"),
                "raw memory access can do anything the process can, so a package must announce it",
                Some("add `requires { native.call; }` to the package's `.zkinit`".into()),
            );
        }
        if let Some(package) = self.dependency_package(span.file) {
            self.native_consent_calls.insert(span, package);
        }
    }

    /// How a diagnostic names the package that wrote `file`, if that package
    /// does not require `native.call`.
    pub(super) fn package_without_native_call(&self, file: FileId) -> Option<String> {
        let package = self
            .sources
            .file(file)
            .identity()
            .map_or(APPLICATION_REQUESTER, |identity| &identity.package);
        if !self.sources.packages_without_native_call.contains(package) {
            return None;
        }
        Some(if package == APPLICATION_REQUESTER {
            "this package".to_owned()
        } else {
            format!("package `{package}`")
        })
    }
}
