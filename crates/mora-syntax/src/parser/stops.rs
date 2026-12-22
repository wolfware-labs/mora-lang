//! The first separator or closing bracket outside nested groups.

use std::num::NonZeroU32;

/// What the lookahead does at a token.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "Halt and Jump are for the type scan")
)]
pub(super) enum Step {
    /// Start a nested group.
    Open,
    /// End the innermost group, or the scan at depth zero.
    Close,
    /// End the scan at depth zero only.
    Stop,
    /// Continue with the next token.
    Skip,
    /// Fail the scan even inside a group.
    Halt,
    /// Continue after a splice at this later index.
    Jump(usize),
}

/// Fill each entry from later ones. Inside a group only the next closer
/// matters. A closer's index plus one is where the outer walk resumes.
/// This fits in a nonzero u32 because a token takes at least one byte (§3.1).
pub(super) fn table(len: usize, step: impl Fn(usize) -> Step) -> Vec<Option<NonZeroU32>> {
    let mut outer = vec![None; len + 1];
    let mut inner = vec![None; len + 1];
    for i in (0..len).rev() {
        let here = || u32::try_from(i + 1).ok().and_then(NonZeroU32::new);
        let next = match step(i) {
            Step::Skip => i + 1,
            Step::Jump(to) => to,
            Step::Halt => continue,
            Step::Close => {
                inner[i] = here();
                outer[i] = inner[i];
                continue;
            }
            Step::Stop => {
                inner[i] = inner[i + 1];
                outer[i] = here();
                continue;
            }
            Step::Open => {
                let Some(close) = stop_at(&inner, i + 1) else {
                    continue;
                };
                close + 1
            }
        };
        inner[i] = inner[next];
        outer[i] = outer[next];
    }
    outer.pop();
    outer
}

pub(super) fn stop_at(table: &[Option<NonZeroU32>], at: usize) -> Option<usize> {
    let after = table.get(at).copied().flatten()?;
    usize::try_from(after.get() - 1).ok()
}

#[cfg(test)]
mod tests {
    use super::{Step, stop_at, table};

    #[test]
    fn stops_at_depth_zero() {
        use Step::{Close, Halt, Jump, Open, Skip, Stop};

        for (steps, expected) in [
            (
                &[Open, Stop, Close, Skip, Stop][..],
                &[Some(4), Some(1), Some(2), Some(4), Some(4)][..],
            ),
            (&[Open, Halt, Close, Stop], &[None, None, Some(2), Some(3)]),
            (&[Jump(2), Stop, Close], &[Some(2), Some(1), Some(2)]),
            (
                &[Open, Jump(3), Close, Close, Stop],
                &[Some(4), Some(3), Some(2), Some(3), Some(4)],
            ),
            (&[Open, Stop], &[None, Some(1)]),
            (&[Close, Skip], &[Some(0), None]),
            (&[Jump(1)], &[None]),
            (&[], &[]),
        ] {
            let stops = table(steps.len(), |at| steps[at]);
            for (at, &want) in expected.iter().enumerate() {
                assert_eq!(stop_at(&stops, at), want, "{steps:?} at {at}");
            }
            assert_eq!(stop_at(&stops, steps.len()), None);
        }
    }
}
