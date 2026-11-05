// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Integer brace ranges (`{1..5}`, `{10..1..3}`) as a value that is iterated,
//! never stored as the list of every number it stands for.

/// The integers `start`, `start ± step`, … up to and including `end`,
/// counting towards `end`. Stepping past either end of `i64` ends the range
/// instead of wrapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IntRange {
    start: i64,
    end: i64,
    /// Always positive; the direction comes from `start` and `end`.
    step: i64,
}

impl IntRange {
    /// A range from `start` to `end` in steps of `|step|`; `None` for a zero
    /// step, which stands for no range at all.
    pub fn new(start: i64, end: i64, step: i64) -> Option<Self> {
        if step == 0 {
            return None;
        }
        Some(Self {
            start,
            end,
            step: i64::try_from(step.unsigned_abs()).unwrap_or(i64::MAX),
        })
    }

    /// Parse the inside of a numeric brace range, `a..b` or `a..b..step`.
    /// Returns the range and whether either bound is zero-padded (`01..10`),
    /// which makes its words text of a fixed width rather than numbers.
    pub fn parse_brace(content: &str) -> Option<(Self, bool)> {
        let mut parts = content.split("..");
        let (first, second) = (parts.next()?, parts.next()?);
        let step = match parts.next() {
            Some(step) if !step.is_empty() => step.parse::<i64>().unwrap_or(1),
            Some(_) => return None,
            None => 1,
        };
        if parts.next().is_some() {
            return None;
        }
        let range = Self::new(first.parse().ok()?, second.parse().ok()?, step)?;
        let padded = |bound: &str| bound.len() > 1 && bound.starts_with('0');
        Some((range, padded(first) || padded(second)))
    }

    /// How many integers the range holds.
    pub fn len(&self) -> u64 {
        (self.end.abs_diff(self.start) / self.step.unsigned_abs()) + 1
    }

    /// A range always holds at least its start.
    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn iter(&self) -> IntRangeIter {
        IntRangeIter {
            next: Some(self.start),
            range: *self,
        }
    }
}

/// The range as it is written in source.
impl std::fmt::Display for IntRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.step == 1 {
            write!(f, "{{{}..{}}}", self.start, self.end)
        } else {
            write!(f, "{{{}..{}..{}}}", self.start, self.end, self.step)
        }
    }
}

impl IntoIterator for IntRange {
    type Item = i64;
    type IntoIter = IntRangeIter;

    fn into_iter(self) -> IntRangeIter {
        self.iter()
    }
}

/// Iterator over an [`IntRange`].
#[derive(Debug, Clone)]
pub struct IntRangeIter {
    next: Option<i64>,
    range: IntRange,
}

impl Iterator for IntRangeIter {
    type Item = i64;

    fn next(&mut self) -> Option<i64> {
        let current = self.next?;
        let IntRange { start, end, step } = self.range;
        self.next = if start <= end {
            current.checked_add(step).filter(|next| *next <= end)
        } else {
            current.checked_sub(step).filter(|next| *next >= end)
        };
        Some(current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(content: &str) -> Vec<i64> {
        IntRange::parse_brace(content)
            .map(|(range, _)| range.iter().collect())
            .unwrap_or_default()
    }

    #[test]
    fn ranges_count_towards_their_end_by_the_step_magnitude() {
        assert_eq!(collect("1..5"), [1, 2, 3, 4, 5]);
        assert_eq!(collect("5..1"), [5, 4, 3, 2, 1]);
        assert_eq!(collect("1..10..3"), [1, 4, 7, 10]);
        assert_eq!(collect("1..10..-3"), [1, 4, 7, 10]);
        assert_eq!(collect("10..1..4"), [10, 6, 2]);
        assert_eq!(collect("-2..2..2"), [-2, 0, 2]);
        assert_eq!(collect("7..7"), [7]);
    }

    #[test]
    fn ranges_stop_at_the_integer_limits() {
        assert_eq!(
            collect("9223372036854775806..9223372036854775807"),
            [i64::MAX - 1, i64::MAX]
        );
        assert_eq!(
            collect("-9223372036854775807..-9223372036854775808"),
            [i64::MIN + 1, i64::MIN]
        );
    }

    #[test]
    fn len_matches_the_iteration() {
        for content in [
            "1..5",
            "5..1",
            "1..10..3",
            "10..1..4",
            "0..0",
            "-5..5..2",
            "1..2..100",
        ] {
            let (range, _) = IntRange::parse_brace(content).expect("range");
            assert_eq!(range.len(), range.iter().count() as u64, "{content}");
        }
    }

    #[test]
    fn padding_and_malformed_ranges_are_recognised() {
        assert_eq!(
            IntRange::parse_brace("01..03").map(|(_, padded)| padded),
            Some(true)
        );
        assert_eq!(
            IntRange::parse_brace("1..3").map(|(_, padded)| padded),
            Some(false)
        );
        for content in ["1..", "..3", "1..3..", "1..3..2..1", "a..e", "1..5..0", "1"] {
            assert!(IntRange::parse_brace(content).is_none(), "{content}");
        }
    }
}
