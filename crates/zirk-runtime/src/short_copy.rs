//! Copies and comparisons of a few bytes without a call.
//!
//! Most of what `String` and `Map` copy or compare is a handful of bytes, where
//! calling `memcpy` or `memcmp` costs more than the work.

/// The longest text handled here.
const SHORT: usize = 32;

/// [`std::ptr::copy_nonoverlapping`] over bytes, inline up to [`SHORT`] of
/// them: two moves of one width, from the start and up to the end, overlapping
/// in the middle.
///
/// # Safety
///
/// As [`std::ptr::copy_nonoverlapping`].
#[inline(always)]
pub(crate) unsafe fn copy_bytes(source: *const u8, destination: *mut u8, len: usize) {
    /// Moves the first and the last `N` of `len` bytes, `len` in `N..=2 * N`.
    #[inline(always)]
    unsafe fn ends<const N: usize>(source: *const u8, destination: *mut u8, len: usize) {
        unsafe {
            // Both are read before either is written.
            let first = source.cast::<[u8; N]>().read_unaligned();
            let last = source.add(len - N).cast::<[u8; N]>().read_unaligned();
            destination.cast::<[u8; N]>().write_unaligned(first);
            destination
                .add(len - N)
                .cast::<[u8; N]>()
                .write_unaligned(last);
        }
    }

    unsafe {
        match len {
            0 => {}
            1..4 => {
                for at in [0, len / 2, len - 1] {
                    *destination.add(at) = *source.add(at);
                }
            }
            4..8 => ends::<4>(source, destination, len),
            8..16 => ends::<8>(source, destination, len),
            16..=SHORT => ends::<16>(source, destination, len),
            _ => std::ptr::copy_nonoverlapping(source, destination, len),
        }
    }
}

/// `left == right`, inline up to [`SHORT`] bytes: the first and the last bytes
/// of both, of one width, overlapping in the middle.
#[inline(always)]
pub(crate) fn same_bytes(left: &[u8], right: &[u8]) -> bool {
    #[inline(always)]
    fn ends<const N: usize>(left: &[u8], right: &[u8]) -> bool {
        let same = |left: Option<&[u8; N]>, right| left == right;
        // Both are compared, so that one branch tells the result.
        same(left.first_chunk(), right.first_chunk()) & same(left.last_chunk(), right.last_chunk())
    }

    let len = left.len();
    if len != right.len() {
        return false;
    }
    match len {
        0 => true,
        1..4 => [0, len / 2, len - 1]
            .iter()
            .all(|&at| left[at] == right[at]),
        4..8 => ends::<4>(left, right),
        8..16 => ends::<8>(left, right),
        16..=SHORT => ends::<16>(left, right),
        _ => left == right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_short_length_copies_exactly_its_bytes() {
        let source: Vec<u8> = (1..=80).collect();
        for len in 0..=70 {
            for offset in 0..4 {
                let mut destination = [0_u8; 80];
                unsafe {
                    copy_bytes(
                        source.as_ptr().add(offset),
                        destination.as_mut_ptr().add(offset),
                        len,
                    );
                }
                let mut expected = [0_u8; 80];
                expected[offset..offset + len].copy_from_slice(&source[offset..offset + len]);
                assert_eq!(destination, expected, "{len} bytes at {offset}");
            }
        }
    }

    #[test]
    fn every_short_length_compares_all_of_its_bytes() {
        let text: Vec<u8> = (1..=80).collect();
        for len in 0..=70 {
            let left = &text[..len];
            let elsewhere = left.to_vec();
            assert!(same_bytes(left, &elsewhere), "{len} equal bytes");
            assert!(!same_bytes(left, &text[..len + 1]), "{len} and one more");
            for at in 0..len {
                let mut other = left.to_vec();
                other[at] ^= 0x80;
                assert!(!same_bytes(left, &other), "byte {at} of {len}");
            }
        }
    }
}
