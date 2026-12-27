//! Names that look alike (Unicode UTS #39, "confusable detection").

use unicode_security::confusable_detection::skeleton;

/// Whether two different names are displayed alike. A pair of ASCII names is
/// left alone: its resemblances, such as `rn` and `m`, are ordinary spelling.
pub(crate) fn look_alike(a: &str, b: &str) -> bool {
    a != b && !(a.is_ascii() && b.is_ascii()) && skeleton(a).eq(skeleton(b))
}
