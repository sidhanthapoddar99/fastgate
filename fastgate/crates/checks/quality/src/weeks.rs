//! Count backwards as commits arrive. A long requested period needs space only
//! back to the first commit it actually contains.

use crate::{Amount, Code, Period, Place, Week};

const WEEK_MS: i64 = 7 * 24 * 60 * 60 * 1000;

impl Period {
    pub(super) fn week(self, when_ms: i64) -> Option<usize> {
        (self.since_ms..self.until_ms)
            .contains(&when_ms)
            .then(|| ((self.until_ms.abs_diff(when_ms) - 1) / WEEK_MS as u64) as usize)
    }

    pub(super) fn finish(self, report: &mut Code, count: usize) {
        let align = |weeks: &mut Vec<Week>| {
            weeks.resize(count, Week::default());
            let mut end = self.until_ms;
            for week in weeks.iter_mut() {
                end = end.saturating_sub(WEEK_MS).max(self.since_ms);
                week.start_ms = end;
            }
            weeks.reverse();
        };
        align(&mut report.code.weeks);
        align(&mut report.tests.weeks);
        for place in &mut report.places {
            if report.unread.binary_search(&place.path).is_ok() {
                place.weeks.clear();
            } else {
                align(&mut place.weeks);
            }
        }
    }
}

pub(super) fn record(weeks: &mut Vec<Week>, index: usize, added: u64, removed: u64) {
    if weeks.len() <= index {
        weeks.resize(index + 1, Week::default());
    }
    weeks[index].added += added;
    weeks[index].removed += removed;
}

impl Week {
    pub fn grew(&self) -> i64 {
        self.added as i64 - self.removed as i64
    }
}

impl Amount {
    pub fn grew(&self) -> i64 {
        self.weeks.iter().map(Week::grew).sum()
    }

    pub fn last_week(&self) -> i64 {
        self.weeks.last().map_or(0, Week::grew)
    }
}

impl Place {
    /// A binary diff leaves growth unknown even when other edits had line counts.
    pub fn grew(&self) -> Option<i64> {
        (!self.weeks.is_empty()).then(|| self.weeks.iter().map(Week::grew).sum())
    }
}
