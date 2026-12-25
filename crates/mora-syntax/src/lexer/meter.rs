//! Work done by lexer scans, measured in tests.

use std::str::{Bytes, CharIndices, Chars};

/// Counts the items a scan reads so tests can bound the lexer's work.
pub(super) trait Meter: Sized {
    /// Records one unit per item a metered scan pulls. For bulk operations,
    /// building the LF index costs one unit per byte of text and each
    /// partition search costs one unit.
    fn read(&self, units: usize);

    fn chars<'s>(&self, text: &'s str) -> Metered<'_, Self, Chars<'s>> {
        Metered {
            meter: self,
            iter: text.chars(),
        }
    }

    fn char_indices<'s>(&self, text: &'s str) -> Metered<'_, Self, CharIndices<'s>> {
        Metered {
            meter: self,
            iter: text.char_indices(),
        }
    }

    fn bytes<'s>(&self, text: &'s str) -> Metered<'_, Self, Bytes<'s>> {
        Metered {
            meter: self,
            iter: text.bytes(),
        }
    }

    /// How many times `byte` repeats at the start of `text`.
    fn run(&self, text: &str, byte: u8) -> usize {
        self.bytes(text).take_while(|&b| b == byte).count()
    }
}

/// Reports each item pulled from either end of the iterator.
pub(super) struct Metered<'m, M, I> {
    meter: &'m M,
    iter: I,
}

impl<M: Meter, I: Iterator> Iterator for Metered<'_, M, I> {
    type Item = I::Item;

    fn next(&mut self) -> Option<Self::Item> {
        self.iter.next().inspect(|_| self.meter.read(1))
    }
}

impl<M: Meter, I: DoubleEndedIterator> DoubleEndedIterator for Metered<'_, M, I> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.iter.next_back().inspect(|_| self.meter.read(1))
    }
}

/// The meter used by ordinary lexing.
pub(super) struct Unmetered;

impl Meter for Unmetered {
    #[inline]
    fn read(&self, _units: usize) {}
}

/// Counts the units the lexer reads in one pass. If a scan exceeds the
/// optional allowance, the counter panics so the test fails before it times out.
#[cfg(test)]
#[derive(Default)]
pub(super) struct Counter {
    units: std::cell::Cell<usize>,
    allowance: Option<usize>,
}

#[cfg(test)]
impl Meter for Counter {
    /// Adds `units` to the count.
    ///
    /// # Panics
    ///
    /// Panics if the new total exceeds the configured allowance.
    fn read(&self, units: usize) {
        let total = self.units() + units;
        if let Some(limit) = self.allowance {
            assert!(
                total <= limit,
                "lexer scan exceeded its allowance of {limit} units after reading {total}"
            );
        }
        self.units.set(total);
    }
}

#[cfg(test)]
impl Counter {
    pub(super) fn new(allowance: Option<usize>) -> Self {
        Self {
            allowance,
            ..Self::default()
        }
    }

    pub(super) fn units(&self) -> usize {
        self.units.get()
    }
}

#[cfg(test)]
mod tests {
    use super::{Counter, Meter, Unmetered};

    #[test]
    fn characters_count_only_the_items_pulled() {
        let meter = Counter::default();
        assert_eq!(meter.chars("ab").count(), 2);
        assert_eq!(meter.units(), 2);

        let meter = Counter::default();
        assert!(!meter.chars("a  ").rev().all(char::is_whitespace));
        assert_eq!(meter.units(), 3);

        let meter = Counter::default();
        assert_eq!(meter.char_indices("éab").nth(1), Some((2, 'a')));
        assert_eq!(meter.units(), 2);
    }

    #[test]
    fn a_run_reads_the_next_byte_only_when_one_follows() {
        let meter = Counter::default();
        assert_eq!(meter.run("{{x", b'{'), 2);
        assert_eq!(meter.units(), 3);

        let meter = Counter::default();
        assert_eq!(meter.run("{{", b'{'), 2);
        assert_eq!(meter.units(), 2);
    }

    #[test]
    fn a_bulk_read_counts_its_units() {
        let meter = Counter::default();
        meter.read(5);
        assert_eq!(meter.units(), 5);
    }

    #[test]
    fn a_scan_may_use_its_whole_allowance() {
        let meter = Counter::new(Some(3));
        meter.read(1);
        assert_eq!(meter.chars("éa").count(), 2);
        assert_eq!(meter.units(), 3);
    }

    #[test]
    #[should_panic(expected = "lexer scan exceeded its allowance of 3 units after reading 4")]
    fn a_scan_stops_on_the_first_item_over_its_allowance() {
        let meter = Counter::new(Some(3));
        meter.read(2);
        meter.chars("abc").for_each(drop);
    }

    #[test]
    fn unmetered_scans_give_the_same_items_as_the_text() {
        let text = "éab  ";
        assert!(Unmetered.chars(text).eq(text.chars()));
        assert!(Unmetered.chars(text).rev().eq(text.chars().rev()));
        assert!(Unmetered.char_indices(text).eq(text.char_indices()));
        assert!(Unmetered.bytes(text).eq(text.bytes()));
        for text in ["{{x", "{{"] {
            assert_eq!(Unmetered.run(text, b'{'), super::super::run(text, b'{'));
        }
    }
}
