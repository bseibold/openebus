//! Stable insertion sort for the short lists of the adapter (device tables,
//! definition records, bound types: at most a few dozen items).
//!
//! `slice::sort` (driftsort) is fast on long slices but is compiled anew for
//! every element type and comparison, 3.5–7.5 KB each on the ESP32-C3; this
//! one is about 100–200 bytes. Quadratic: not for long slices.

/// Sorts `v` stably so that no item is `less` than the one before it.
pub fn sort_by<T>(v: &mut [T], mut less: impl FnMut(&T, &T) -> bool) {
    for i in 1..v.len() {
        let mut j = i;
        while j > 0 && less(&v[j], &v[j - 1]) {
            v.swap(j, j - 1);
            j -= 1;
        }
    }
}

/// Sorts `v` stably by `key`.
pub fn sort_by_key<T, K: Ord>(v: &mut [T], mut key: impl FnMut(&T) -> K) {
    sort_by(v, |a, b| key(a) < key(b));
}

/// Sorts `v` (stably).
pub fn sort<T: Ord>(v: &mut [T]) {
    sort_by(v, |a, b| a < b);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn sorts_stably() {
        let mut v = [(3, 'a'), (1, 'b'), (3, 'c'), (2, 'd'), (1, 'e')];
        sort_by_key(&mut v, |x| x.0);
        assert_eq!(v, [(1, 'b'), (1, 'e'), (2, 'd'), (3, 'a'), (3, 'c')]);
        let mut e: [u8; 0] = [];
        sort(&mut e);
        // against the standard sort, many lengths and patterns
        let mut seed = 1u32;
        for len in 0..40 {
            let mut v: Vec<(u8, usize)> = (0..len)
                .map(|i| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    ((seed >> 16) as u8 % 7, i)
                })
                .collect();
            let mut w = v.clone();
            sort_by_key(&mut v, |x| x.0);
            w.sort_by_key(|x| x.0);
            assert_eq!(v, w);
        }
    }
}
