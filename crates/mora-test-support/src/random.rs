//! The fixed-seed generator the property tests share.

/// A xorshift64 generator: the same seed gives the same values, so a test
/// that draws its cases from one runs the same cases every time.
#[derive(Debug, Clone)]
pub struct Xorshift(u64);

impl Xorshift {
    /// A generator that starts from `seed`, which must not be 0 (a zero
    /// state stays zero).
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// The next value.
    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// The next value below `bound`.
    ///
    /// # Panics
    ///
    /// When `bound` is 0.
    pub fn below(&mut self, bound: usize) -> usize {
        // A `usize` fits in 64 bits on every target, and a value below a
        // `usize` bound fits a `usize`; the fallbacks only keep the
        // conversions total.
        let bound = u64::try_from(bound).unwrap_or(u64::MAX);
        usize::try_from(self.next_u64() % bound).unwrap_or(usize::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::Xorshift;

    /// The first values of the generator for one seed, so a change to its
    /// steps shows here and not as different cases in every test.
    #[test]
    fn a_seed_gives_the_same_values_each_time() {
        let mut random = Xorshift::new(0x2545_f491_4f6c_dd1d);
        assert_eq!(random.next_u64(), 0x7f6c_280b_eaa8_e3e7);
        assert_eq!(random.next_u64(), 0xe471_1987_1cf9_abe0);
        assert_eq!(random.next_u64(), 0x3517_4a41_58b8_a0b7);
        let mut again = Xorshift::new(0x2545_f491_4f6c_dd1d);
        assert_eq!(again.below(10), 1);
        assert_eq!(again.below(10), 8);
        assert_eq!(again.below(10), 5);
    }
}
