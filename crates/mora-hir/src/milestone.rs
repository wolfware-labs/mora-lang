//! A milestone of the roadmap, which a name the standard library promises
//! or a body a later milestone lowers waits for.

use std::fmt;

/// A milestone of the roadmap, as `M3.9`. A later milestone compares
/// greater: the phase first, then the milestone within it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Milestone {
    /// The phase, as `3` in `M3.9`.
    pub phase: u8,
    /// The milestone within the phase, as `9` in `M3.9`.
    pub number: u8,
}

impl Milestone {
    /// The milestone `M<phase>.<number>`.
    pub const fn new(phase: u8, number: u8) -> Self {
        Self { phase, number }
    }
}

/// M5.19, foreign functions, which bring `extern` functions (§13.9) to
/// every project; until then only the standard library declares them.
pub const FOREIGN_FUNCTIONS: Milestone = Milestone::new(5, 19);

impl fmt::Display for Milestone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "M{}.{}", self.phase, self.number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_milestone_is_written_as_the_roadmap_writes_it() {
        assert_eq!(Milestone::new(5, 8).to_string(), "M5.8");
        assert_eq!(Milestone::new(3, 13).to_string(), "M3.13");
    }

    #[test]
    fn a_later_phase_comes_later_whatever_the_number() {
        assert!(Milestone::new(2, 11) < Milestone::new(3, 1));
        assert!(Milestone::new(3, 9) < Milestone::new(3, 10));
        assert_eq!(
            Milestone::new(3, 7).max(Milestone::new(3, 7)),
            Milestone::new(3, 7)
        );
    }
}
