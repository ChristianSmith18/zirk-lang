//! The standard library sources that travel inside the toolchain.
//!
//! A bundled file is one the toolchain took from this table; its package
//! identity says so. Its name is for people to read: it is not a path, and
//! nothing is trusted because of how a file is named.

/// What every bundled file name starts with. It is relative, so it never equals
/// the name of a file loaded from disk, which is always absolute.
pub const ROOT: &str = "<zirk>/stdlib/std";

/// Every bundled source by its path below `stdlib/std`, sorted.
pub const SOURCES: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/bundled_stdlib.rs"));

/// The text of a bundled file, such as `io/package.zrk`.
pub fn source(relative: &str) -> Option<&'static str> {
    SOURCES
        .binary_search_by_key(&relative, |(path, _)| path)
        .ok()
        .map(|index| SOURCES[index].1)
}

/// The name diagnostics show for a bundled file.
pub fn name(relative: &str) -> String {
    format!("{ROOT}/{relative}")
}

/// The path below `stdlib/std` of a name made by [`name`].
pub fn relative(name: &str) -> Option<&str> {
    name.strip_prefix(ROOT)?.strip_prefix('/')
}

/// The bundled packages, without their `std.` prefix.
pub fn packages() -> impl Iterator<Item = &'static str> {
    SOURCES
        .iter()
        .filter_map(|(path, _)| path.strip_suffix("/package.zrk"))
}

/// The files that publish the modules of `package` that only an import of their
/// own name loads, such as `environment/file_package.zrk`.
pub fn separate_modules(package: &str) -> impl Iterator<Item = &'static str> {
    SOURCES.iter().filter_map(move |(path, _)| {
        let file = path.strip_prefix(package)?.strip_prefix('/')?;
        (file.ends_with("_package.zrk") && !file.contains('/')).then_some(*path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_file_is_found_by_its_name() {
        assert!(packages().any(|package| package == "io"));
        for (path, text) in SOURCES {
            assert_eq!(relative(&name(path)), Some(*path));
            assert_eq!(source(path), Some(*text));
        }
        assert_eq!(source("io/missing.zrk"), None);
        assert_eq!(relative("/stdlib/std/io/package.zrk"), None);
    }
}
