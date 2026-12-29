//! Copies of a few bytes without a call.
//!
//! Most of what `String` and `Map` copy is a handful of bytes, where calling
//! `memcpy` costs more than the copy.

/// The longest copy made here.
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
}
