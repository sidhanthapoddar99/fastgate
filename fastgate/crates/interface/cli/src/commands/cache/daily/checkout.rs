//! Checkout cleanup runs after the answer. Age and size have independent clocks.

use super::super::old_builds::{large, removed, unmeasured};
use super::{
    AfterAnswer, DAY_MS, Day, Folder, How, Instant, RetentionSection, Rule, automatic, name,
    now_ms, old,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// A checkout can fill in hours, but a warm run should only read the existing day note.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Checked {
    pub(super) at: u64,
    warned: u64,
    #[serde(default)]
    stamps: BTreeMap<String, String>,
    /// The size of each of its build folders, as the last walk left it.
    #[serde(default)]
    bytes: BTreeMap<String, u64>,
    /// When the time budget ran out while deleting moved units, finish on the next run.
    #[serde(default)]
    pub(super) pending_delete: bool,
    /// The walk had the whole time budget and still ran out, so wait a day before trying again.
    #[serde(default)]
    slow: bool,
}

impl Checked {
    fn due(&self) -> bool {
        let wait = if self.slow { DAY_MS } else { 15 * 60 * 1000 };
        self.pending_delete || now_ms().saturating_sub(self.at) >= wait
    }

    /// Its build folders, each with its size when a walk came to its end there.
    pub(super) fn folders(&self) -> impl Iterator<Item = (&Path, Option<u64>)> {
        let sized = self.bytes.iter().map(|(dir, bytes)| (dir, Some(*bytes)));
        let others = self
            .stamps
            .keys()
            .filter(|dir| !self.bytes.contains_key(*dir));
        let all = sized.chain(others.map(|dir| (dir, None)));
        all.map(|(dir, bytes)| (Path::new(dir), bytes))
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
        if self.runs.is_empty() {
            return;
        }
        let versions = daily && automatic(set).is_some();
        let measure = set.checkout_builds > 0 && self.size_due(day);
        if daily && !versions {
            day.checkouts.insert(name(&self.root));
        }
        if !versions && !measure {
            return;
        }
        let folders = old::of_checkout(&self.root, &self.runs);
        if versions
            && let Some(rule) = automatic(set)
            && own_versions(&folders, rule, How::Until(until), said)
        {
            day.checkouts.insert(name(&self.root));
        }
        if measure {
            let check = day.sizes.entry(name(&self.root)).or_default();
            check.measure(&folders, set, (until, daily), said);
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
    /// Looks at the size of each folder. A walk that ran out of time after the `daily` cleaning used
    /// some of it proves nothing about the folder, so the check stays due for the next run.
    fn measure(
        &mut self,
        folders: &[Folder],
        set: &RetentionSection,
        (until, daily): (Instant, bool),
        said: &mut Vec<String>,
    ) {
        let limit = set.checkout_builds;
        if limit == 0 {
            return;
        }
        let now = now_ms();
        self.pending_delete = false;
        let mut ran_out = false;
        for folder in folders {
            let key = folder.build_key();
            let seen = self.stamps.get(&key).map(String::as_str);
            let trimmed = folder.trim(limit, seen, true, Some(until));
            self.pending_delete |= trimmed.pending_delete;
            let cut = trimmed.cleaned.unfinished && !trimmed.pending_delete;
            ran_out |= cut;
            // An unchanged folder is not walked again, and keeps the size from before.
            if trimmed.size.bytes > 0 {
                let left = trimmed.size.bytes.saturating_sub(trimmed.cleaned.bytes);
                self.bytes.insert(key.clone(), left);
            }
            if let Some(stamp) = trimmed.stamp {
                self.stamps.insert(key, stamp);
            } else if trimmed.cleaned.unfinished {
                self.stamps.remove(&key);
            }
            let line = if trimmed.size.bytes > limit {
                large(&trimmed.size, &trimmed.cleaned, limit)
            } else if cut && !daily {
                unmeasured(&folder.build_key())
            } else {
                continue;
            };
            if now.abs_diff(self.warned) >= DAY_MS {
                said.push(line);
                self.warned = now;
            }
        }
        self.slow = ran_out && !daily;
        if !self.pending_delete && !(ran_out && daily) {
            self.at = self.at.max(now);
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

    #[test]
    fn a_clock_jump_back_does_not_make_the_size_check_due() {
        let check = Checked {
            at: now_ms() + 30 * 60 * 1000,
            ..Checked::default()
        };
        assert!(!check.due());
    }

    fn sample_checkout() -> (tempfile::TempDir, Vec<Folder>, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname='a'\n").unwrap();
        std::fs::create_dir_all(root.join("target/debug/incremental")).unwrap();
        let sub = root.join("target/debug/build/a/0000000000000001/out/sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            root.join("target/CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n# created by cargo.\n",
        )
        .unwrap();
        std::fs::write(root.join("target/debug/.cargo-build-lock"), "").unwrap();
        std::fs::write(sub.join("data"), "payload").unwrap();
        let folders = old::around(root);
        assert_eq!(folders.len(), 1);
        (dir, folders, sub)
    }

    #[test]
    fn checkout_builds_never_does_not_lock_or_walk() {
        if !old::CLEANS {
            return;
        }
        let (_dir, folders, _sub) = sample_checkout();
        let off = RetentionSection {
            checkout_builds: 0,
            ..RetentionSection::default()
        };
        let until = Instant::now() + std::time::Duration::from_secs(10);
        let mut check = Checked::default();
        let mut said = Vec::new();
        check.measure(&folders, &off, (until, false), &mut said);
        assert!(said.is_empty() && check.at == 0 && check.stamps.is_empty());
    }

    #[test]
    fn an_unchanged_folder_is_not_walked_again_even_a_day_later() {
        if !old::CLEANS {
            return;
        }
        let (_dir, folders, sub) = sample_checkout();
        let on = RetentionSection {
            checkout_builds: 1,
            ..RetentionSection::default()
        };
        let until = Instant::now() + std::time::Duration::from_secs(10);
        let mut check = Checked::default();
        let mut said = Vec::new();
        check.measure(&folders, &on, (until, false), &mut said);
        assert_eq!(said.len(), 1);
        assert!(!check.stamps.is_empty() && check.at > 0);
        let sizes = check.bytes.clone();
        let key = folders[0].build_key();
        assert!(sizes.get(&key) > Some(&0), "{sizes:?}");
        said.clear();
        check.at = check.at.saturating_sub(2 * DAY_MS);
        check.warned = check.warned.saturating_sub(2 * DAY_MS);
        check.measure(&folders, &on, (until, false), &mut said);
        assert!(said.is_empty(), "unchanged folder must not be walked again");
        assert_eq!(check.bytes, sizes, "its size is still known");
        let extra = sub
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("0000000000000002");
        std::fs::create_dir_all(&extra).unwrap();
        check.at = check.at.saturating_sub(16 * 60 * 1000);
        check.measure(&folders, &on, (until, false), &mut said);
        assert_eq!(said.len(), 1, "changed folder must be walked again");
    }

    #[test]
    fn a_timed_out_walk_retries_after_a_day_instead_of_stamping_as_seen() {
        if !old::CLEANS {
            return;
        }
        let (_dir, folders, _sub) = sample_checkout();
        let on = RetentionSection {
            checkout_builds: 1,
            ..RetentionSection::default()
        };
        let mut check = Checked::default();
        let mut said = Vec::new();
        check.measure(&folders, &on, (Instant::now(), true), &mut said);
        assert!(
            check.due() && check.stamps.is_empty() && said.is_empty(),
            "the daily cleaning took the time, so the next run looks again"
        );
        check.measure(&folders, &on, (Instant::now(), false), &mut said);
        assert!(
            check.stamps.is_empty(),
            "timed-out walk must not be stamped"
        );
        assert!(check.at > 0);
        assert!(
            said.len() == 1 && said[0].contains("fastgate cache prune --apply"),
            "{said:?}"
        );
        said.clear();
        check.at = check.at.saturating_sub(16 * 60 * 1000);
        assert!(!check.due(), "must wait a day before retrying a slow walk");
        check.at = check.at.saturating_sub(DAY_MS);
        assert!(check.due(), "must retry after a day");
        check.warned = check.warned.saturating_sub(2 * DAY_MS);
        let until = Instant::now() + std::time::Duration::from_secs(10);
        check.measure(&folders, &on, (until, false), &mut said);
        assert_eq!(said.len(), 1);
        assert!(!check.stamps.is_empty());
    }
}
