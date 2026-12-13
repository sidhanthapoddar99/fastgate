//! A total that knows what it misses, and the ratio of two of them.

use crate::fmt::{UNKNOWN, tenths};

/// `known` adds up what was measured. `missing` of the `of` parts were not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Sum {
    pub(crate) known: u64,
    pub(crate) missing: u64,
    pub(crate) of: u64,
}

impl Sum {
    /// Nothing of it is missing.
    pub(crate) fn exactly(known: u64) -> Self {
        Self {
            known,
            missing: 0,
            of: known,
        }
    }

    pub(crate) fn add(&mut self, known: u64, missing: u64, of: u64) {
        self.known = self.known.saturating_add(known);
        self.missing = self.missing.saturating_add(missing);
        self.of = self.of.saturating_add(of);
    }

    /// `None`: none of these `of` parts was measured.
    pub(crate) fn add_all(&mut self, known: Option<u64>, of: u64) {
        let missing = if known.is_some() { 0 } else { of };
        self.add(known.unwrap_or_default(), missing, of);
    }

    pub(crate) fn exact(&self) -> bool {
        self.missing == 0
    }

    /// Nothing at all was measured.
    pub(crate) fn unknown(&self) -> bool {
        self.of > 0 && self.missing >= self.of
    }

    /// `902`, `902+` when some are missing, `unknown` when all are.
    pub(crate) fn show(&self, f: impl Fn(u64) -> String) -> String {
        match () {
            () if self.unknown() => UNKNOWN.to_owned(),
            () if self.exact() => f(self.known),
            () => format!("{}+", f(self.known)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Ratio {
    Exact(f64),
    AtLeast(f64),
    AtMost(f64),
    Unknown,
}

/// A top that misses some gives at least this much, a bottom that misses some at most. With both,
/// or with a bottom of 0, nothing can be said.
pub(crate) fn ratio(top: &Sum, bottom: &Sum) -> Ratio {
    if top.unknown() || bottom.unknown() || bottom.known == 0 {
        return Ratio::Unknown;
    }
    let value = top.known as f64 / bottom.known as f64;
    match (top.exact(), bottom.exact()) {
        (true, true) => Ratio::Exact(value),
        // Shown with one decimal, and a floor must not be rounded up.
        (false, true) => Ratio::AtLeast(tenths(value)),
        (true, false) => Ratio::AtMost(value),
        (false, false) => Ratio::Unknown,
    }
}

impl Ratio {
    /// `8.9`, or `8.9+` for a floor, as a cell shows it. `None`: nothing to show.
    pub(crate) fn cell(&self, f: impl Fn(f64) -> String) -> Option<String> {
        match self {
            Self::Exact(v) => Some(f(*v)),
            Self::AtLeast(v) => Some(format!("{}+", f(*v))),
            Self::AtMost(_) | Self::Unknown => None,
        }
    }

    /// `8.9`, `at least 8.9`, `at most 8.9` or `unknown`.
    pub(crate) fn show(&self, f: impl Fn(f64) -> String) -> String {
        match self {
            Self::Exact(v) => f(*v),
            Self::AtLeast(v) => format!("at least {}", f(*v)),
            Self::AtMost(v) => format!("at most {}", f(*v)),
            Self::Unknown => UNKNOWN.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(known: u64, missing: u64, of: u64) -> Sum {
        Sum { known, missing, of }
    }

    #[test]
    fn a_floor_shows_a_plus_and_nothing_measured_is_unknown_and_not_0() {
        let show = |s: Sum| s.show(|n| n.to_string());
        assert_eq!(show(sum(902, 0, 138)), "902");
        assert_eq!(show(sum(902, 3, 138)), "902+");
        assert_eq!(show(sum(0, 3, 3)), "unknown");
        assert_eq!(show(sum(0, 0, 0)), "0", "no run wrote nothing");
    }

    #[test]
    fn a_ratio_says_which_side_it_can_be_wrong_on() {
        let exact = sum(80, 0, 4);
        let floor = sum(80, 1, 4);
        assert_eq!(ratio(&exact, &sum(10, 0, 4)), Ratio::Exact(8.0));
        assert_eq!(ratio(&floor, &sum(10, 0, 4)), Ratio::AtLeast(8.0));
        assert_eq!(ratio(&sum(897, 1, 4), &sum(100, 0, 4)), Ratio::AtLeast(8.9));
        assert_eq!(ratio(&exact, &sum(10, 1, 4)), Ratio::AtMost(8.0));
        assert_eq!(ratio(&floor, &sum(10, 1, 4)), Ratio::Unknown);
        assert_eq!(ratio(&exact, &sum(0, 0, 0)), Ratio::Unknown);
        assert_eq!(ratio(&sum(0, 4, 4), &sum(10, 0, 4)), Ratio::Unknown);
        let show = |r: Ratio| r.show(|v| format!("{v:.1}"));
        assert_eq!(show(Ratio::AtLeast(8.94)), "at least 8.9");
        assert_eq!(show(Ratio::Unknown), "unknown");
    }
}
