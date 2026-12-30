//! Says whether a recursive sort of an array of numbers should go through it in
//! blocks of elements. It only reads the array: whichever way it answers, the
//! program does the same, only at another speed.

use std::cell::Cell;

/// Arrays shorter than this are not sampled.
const LEAST: i64 = 8192;
/// Windows of neighbours spread over the array, and the elements of each.
const WINDOWS: i64 = 64;
const WIDTH: i64 = 16;
/// Between how many changes of direction blocks pay. Values in no order change
/// direction in two of three of the 896 places where they can.
const CHANGES: std::ops::RangeInclusive<u32> = 400..=756;
/// Elements read again to see whether an array is still the one sampled.
const PROBES: usize = 4;
/// Arrays whose answer each thread keeps.
const KEPT: usize = 4;
/// Times one answer for blocks is given. An array entered more often than that
/// while the elements read stay as they were is being sorted by small ranges,
/// which blocks do not pay for.
const USES: u32 = 16;

#[derive(Clone, Copy)]
struct Seen {
    data: usize,
    length: i64,
    probes: [u64; PROBES],
    /// How many more times to answer with blocks.
    left: u32,
}

thread_local! {
    static SEEN: [Cell<Seen>; KEPT] = const {
        [const {
            Cell::new(Seen { data: 0, length: 0, probes: [0; PROBES], left: 0 })
        }; KEPT]
    };
}

/// An element of `size` bytes. `class` is 0 for unsigned integers, 1 for signed
/// ones and 2 for floats.
///
/// # Safety
///
/// `size` is 4 or 8, `data` holds elements of that size and `at` is one of them. Another thread
/// may be writing it, as for any read of an array.
unsafe fn element(data: *const u8, at: i64, size: u32) -> u64 {
    let at = at as usize;
    unsafe {
        if size == 4 {
            u64::from(data.cast::<u32>().add(at).read_volatile())
        } else {
            data.cast::<u64>().add(at).read_volatile()
        }
    }
}

/// A key that orders and compares as the value does, or `None` for a `NaN`.
fn key(bits: u64, size: u32, class: u32) -> Option<i128> {
    let shift = 64 - 8 * size;
    Some(match class {
        0 => i128::from(bits),
        1 => i128::from(((bits << shift) as i64) >> shift),
        _ => {
            let value = if size == 4 {
                f64::from(f32::from_bits(bits as u32))
            } else {
                f64::from_bits(bits)
            };
            if value.is_nan() {
                return None;
            }
            // Both zeros are one value; the others order as their bits once
            // the negative ones are turned over.
            let bits = (value + 0.0).to_bits() as i64;
            i128::from(bits ^ (((bits >> 63) as u64) >> 1) as i64)
        }
    })
}

/// Whether the sample looks like values in no order and with few repeats.
///
/// # Safety
///
/// `data` holds `length >= LEAST` elements of `size` bytes.
///
/// Kept out of the caller: its tables are a large frame, which every call of
/// the caller would otherwise set up.
#[inline(never)]
unsafe fn sample(data: *const u8, length: i64, size: u32, class: u32) -> bool {
    const SAMPLED: usize = (WINDOWS * WIDTH) as usize;
    const TABLE: usize = 4 * SAMPLED;
    let mut keys = [0i128; SAMPLED];
    let mut changes = 0;
    let step = (length - WIDTH) / WINDOWS;
    for window in 0..WINDOWS {
        let mut rose = false;
        for k in 0..WIDTH {
            let at = (window * WIDTH + k) as usize;
            let bits = unsafe { element(data, window * step + k, size) };
            let Some(value) = key(bits, size, class) else {
                return false;
            };
            keys[at] = value;
            if k > 0 {
                let before = keys[at - 1];
                if value == before {
                    return false;
                }
                let rises = value > before;
                changes += u32::from(k > 1 && rises != rose);
                rose = rises;
            }
        }
    }
    if !CHANGES.contains(&changes) {
        return false;
    }
    // Any value twice.
    let mut table = [0u16; TABLE];
    for (at, value) in keys.iter().enumerate() {
        let mixed = (*value as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32;
        let mut slot = mixed as usize % TABLE;
        while table[slot] != 0 {
            if keys[usize::from(table[slot]) - 1] == *value {
                return false;
            }
            slot = (slot + 1) % TABLE;
        }
        table[slot] = at as u16 + 1;
    }
    true
}

/// Whether to take the copy that scans in blocks. The answer for an array is
/// kept while its length and a few of its elements stay the same, so that many
/// calls on small ranges of it do not sample it each time.
///
/// # Safety
///
/// `data` holds `length` elements of `size` bytes, 4 or 8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_scan_select(
    data: *const u8,
    length: i64,
    size: u32,
    class: u32,
) -> u8 {
    if length < LEAST {
        return 0;
    }
    let mut probes = [0; PROBES];
    let apart = (length - 1) / (PROBES as i64 - 1);
    for (k, probe) in probes.iter_mut().enumerate() {
        *probe = unsafe { element(data, k as i64 * apart, size) };
    }
    SEEN.with(|seen| {
        // Arrays this long start apart from each other.
        let kept = &seen[(data as usize >> 14) % KEPT];
        let mut now = kept.get();
        if now.data != data as usize || now.length != length || now.probes != probes {
            let pays = unsafe { sample(data, length, size, class) };
            now = Seen {
                data: data as usize,
                length,
                probes,
                left: if pays { USES } else { 0 },
            };
        }
        let answer = now.left > 0;
        now.left = now.left.saturating_sub(1);
        kept.set(now);
        u8::from(answer)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn says(values: &[i32]) -> bool {
        let data = values.as_ptr().cast();
        unsafe { zirk_rt_scan_select(data, values.len() as i64, 4, 1) != 0 }
    }

    fn scattered(length: usize, distinct: u64) -> Vec<i32> {
        let mut seed = 42u64;
        (0..length)
            .map(|_| {
                seed = seed * 16807 % 2_147_483_647;
                (seed % distinct) as i32
            })
            .collect()
    }

    #[test]
    fn blocks_are_taken_for_values_in_no_order_with_few_repeats() {
        assert!(says(&scattered(100_000, 1 << 31)));
        assert!(!says(&scattered(100_000, 16)));
        assert!(!says(&vec![7; 100_000]));
        assert!(!says(&(0..100_000).collect::<Vec<_>>()));
        assert!(!says(&(0..100_000).rev().collect::<Vec<_>>()));
        assert!(!says(&scattered(100, 1 << 31)));
    }

    #[test]
    fn an_array_entered_over_and_over_is_left_to_the_plain_copy() {
        let values = scattered(100_000, 1 << 31);
        for _ in 0..USES {
            assert!(says(&values));
        }
        assert!(!says(&values));
        assert!(!says(&values));
    }

    #[test]
    fn a_nan_counts_as_a_repeat() {
        let mut values: Vec<f64> = scattered(100_000, 1 << 31)
            .into_iter()
            .map(f64::from)
            .collect();
        let says = |values: &[f64]| unsafe {
            zirk_rt_scan_select(values.as_ptr().cast(), values.len() as i64, 8, 2) != 0
        };
        assert!(says(&values));
        values[0] = f64::NAN;
        assert!(!says(&values));
    }
}
