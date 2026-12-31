//! Checkout cleanup runs after the answer. Age and size have independent clocks.

use super::super::old_builds::{large, removed};
use super::{
    AfterAnswer, DAY_MS, Day, Folder, How, Instant, RetentionSection, Rule, automatic, name,
    now_ms, old,
};
use serde::{Deserialize, Serialize};

/// A checkout can fill in hours, but a warm run should only read the existing day note.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Checked {
    pub(super) at: u64,
    warned: u64,
    measured: u64,
    /// When the time budget ran out, repeat the full look next time.
    retry: bool,
}

impl Checked {
    fn due(&self) -> bool {
        now_ms().abs_diff(self.at) >= 15 * 60 * 1000
    }
}

impl AfterAnswer {
    pub(super) fn checkout(
        &self,
        day: &mut Day,
        daily: bool,
        set: &RetentionSection,
        until: Instant,
        said: &mut Vec<String>,
    ) {
        let measure = self.size_due(day);
        if self.runs.is_empty() || (!daily && !measure) {
            return;
        }
        let folders = old::of_checkout(&self.root, &self.runs);
        if daily
            && automatic(set)
                .is_none_or(|rule| own_versions(&folders, rule, How::Until(until), said))
        {
            day.checkouts.insert(name(&self.root));
        }
        if measure {
            let check = day.sizes.entry(name(&self.root)).or_default();
            check.measure(&folders, set, until, said);
        }
    }

    /// Whether a run here builds with Cargo, and nobody cleaned this checkout since the last look.
    pub(super) fn is_new(&self, day: &Day) -> bool {
        !self.runs.is_empty() && !day.checkouts.contains(&name(&self.root))
    }

    pub(super) fn size_due(&self, day: &Day) -> bool {
        old::CLEANS
            && !self.runs.is_empty()
            && day.sizes.get(&name(&self.root)).is_none_or(Checked::due)
    }
}

impl Checked {
    fn measure(
        &mut self,
        folders: &[Folder],
        set: &RetentionSection,
        until: Instant,
        said: &mut Vec<String>,
    ) {
        let now = now_ms();
        let daily = self.retry || now.abs_diff(self.measured) >= DAY_MS;
        let enabled = set.checkout_builds > 0;
        let limit = if enabled {
            set.checkout_builds
        } else {
            RetentionSection::default().checkout_builds
        };
        let mut busy = false;
        self.retry = false;
        for folder in folders {
            let since = if daily { 0 } else { self.at };
            let (size, cleaned) = folder.trim(limit, since, enabled, Some(until));
            busy |= cleaned.busy;
            self.retry |= cleaned.unfinished || !cleaned.failed.is_empty();
            if size.bytes > limit && now.abs_diff(self.warned) >= DAY_MS {
                said.push(large(&size, &cleaned, limit, enabled));
                self.warned = now;
            }
        }
        if !busy {
            self.at = now;
            if daily && !self.retry {
                self.measured = now;
            }
        }
    }
}

/// Removes the old versions in the checkout, and says whether that came to its end.
pub(super) fn own_versions(
    folders: &[Folder],
    rule: Rule,
    how: How,
    said: &mut Vec<String>,
) -> bool {
    let mut ended = true;
    for folder in folders.iter().filter(|folder| folder.due()) {
        let cleaned = folder.clean(how.until(), rule);
        ended &= !cleaned.unfinished && !cleaned.busy;
        if cleaned.versions > 0 {
            said.push(removed(&cleaned));
        }
    }
    ended
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_warm_run_skips_the_size_check_but_a_later_run_that_day_can_trim() {
        let mut check = Checked::default();
        assert!(check.due());
        check.at = now_ms();
        assert!(!check.due());
        check.at -= 16 * 60 * 1000;
        assert!(check.due());
    }
}
