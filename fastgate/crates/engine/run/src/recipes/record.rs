//! What a checkout writes down of a block at its end: hashes, and never a copy of a file.

pub(super) mod texts;

use super::code::Code;
use super::moment::Moment;
use super::{Blocks, files};
use fastgate_base::rerun_cause::MAX_CHANGED_NAMES;
use fastgate_cache::input::InputStamp;
use fastgate_workspace::select::chosen::taken;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// One block's last end in this checkout.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Record {
    /// The key of everything that it depended on. `None` when its inputs moved while it ran, or
    /// when nobody can tell what they are.
    pub(super) key: Option<String>,
    /// Why nobody can tell what they are.
    #[serde(default)]
    pub(super) unknown: Option<String>,
    /// The digest of what is no file in that key, such as its commands.
    pub(super) settings: String,
    /// The files in that key. Their times and sizes spare reading them again.
    #[serde(with = "texts::stamps")]
    pub(super) inputs: Vec<InputStamp>,
    /// The code that its language found, and what says that it is still all of it.
    pub(super) code: Option<Code>,
    pub(super) made: Files,
    /// Highest mean core use with these settings, rounded up. Never part of its key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) threads: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) folder: Option<super::folder::Measurement>,
    /// The grant under which it ran.
    pub(super) grant: Option<String>,
    /// How its last run failed. Then nothing of it is kept.
    pub(super) failed: Option<Failure>,
    /// The values that a run has now, or had when it was gone before its cleanup.
    #[serde(default)]
    pub(super) open: Option<BTreeMap<String, String>>,
    /// What changed in `made` compared to the previous good end, if anything changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) last_diff: Option<MadeDiff>,
}

/// Bounded summary of what changed in a block's outputs between two consecutive good ends.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct MadeDiff {
    /// Content digest (`Files::content(&[])`) of the previous good end's outputs.
    pub(crate) from: String,
    /// Content digest (`Files::content(&[])`) of this good end's outputs.
    pub(crate) to: String,
    /// Relative paths modified in place (existed in both with different digests), capped at 20.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) modified: Vec<String>,
    /// Total count of files modified in place.
    #[serde(default)]
    pub(crate) modified_count: u32,
    /// Total count of files added or removed.
    #[serde(default)]
    pub(crate) added_or_removed: u32,
}

impl MadeDiff {
    /// Computes the diff between `prior` and `now` in memory. Returns `None` when nothing changed.
    pub(crate) fn between(prior: &Files, now: &Files) -> Option<Self> {
        if prior.each == now.each {
            return None;
        }
        let mut modified = Vec::new();
        let mut modified_count: u32 = 0;
        let mut added_or_removed: u32 = 0;
        for (path, digest) in &now.each {
            match prior.each.get(path) {
                Some(old) if old != digest => {
                    modified_count = modified_count.saturating_add(1);
                    if modified.len() < MAX_CHANGED_NAMES {
                        modified.push(path.clone());
                    }
                }
                Some(_) => {}
                None => added_or_removed = added_or_removed.saturating_add(1),
            }
        }
        for path in prior.each.keys() {
            if !now.each.contains_key(path) {
                added_or_removed = added_or_removed.saturating_add(1);
            }
        }
        Some(Self {
            from: prior.content(&[]),
            to: now.content(&[]),
            modified,
            modified_count,
            added_or_removed,
        })
    }
}

/// What a run of a block starts with.
pub(super) struct Open {
    pub(super) folder: Option<super::folder::Measurement>,
    /// The values of a run before that is gone and never cleaned up.
    pub(super) left: Option<BTreeMap<String, String>>,
    pub(super) given: Result<BTreeMap<String, String>, String>,
}

/// The files that a block made.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Files {
    /// The digest of each one's content, by its path.
    #[serde(with = "texts::digests")]
    pub(crate) each: BTreeMap<String, String>,
    /// The digest of their names, sizes and times, unless one is too new to rest on them.
    pub(crate) seen: Option<String>,
    /// Metadata digests only for files already settled at the time of the read.
    #[serde(
        default,
        with = "texts::digests",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub(crate) stable: Arc<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Failure {
    /// `None` when its log says it.
    pub(super) why: Option<String>,
    pub(super) log: PathBuf,
}

impl Blocks<'_> {
    pub(super) fn record(&self, name: &str, moment: &Moment) -> Option<Arc<Record>> {
        moment.record(name, || self.store.get(&selector(name)))
    }

    /// What changed in the block's outputs on its last good run, if recorded.
    pub(crate) fn last_diff(&self, name: &str, moment: &Moment) -> Option<MadeDiff> {
        self.record(name, moment)
            .and_then(|record| record.last_diff.clone())
    }

    /// Project-relative paths written by recipes behind `target` whose recorded digest from the
    /// recipe's last good end matches both `before_snap` and a fresh read at `after_moment`.
    pub(crate) fn unchanged_made(
        &self,
        target: &str,
        before_snap: &BTreeMap<String, Result<Files, String>>,
        after_moment: &Moment,
    ) -> BTreeSet<String> {
        let mut same = BTreeSet::new();
        for name in self.config.recipes.needed([target]) {
            let Some(record) = self
                .record(name, after_moment)
                .filter(|r| r.failed.is_none())
            else {
                continue;
            };
            let Some(Ok(before)) = before_snap.get(name) else {
                continue;
            };
            let Ok(after) = self.made(name, after_moment) else {
                continue;
            };
            for (path, recorded) in &record.made.each {
                if before.each.get(path) == Some(recorded) && after.each.get(path) == Some(recorded)
                {
                    same.insert(path.clone());
                }
            }
        }
        same
    }

    /// A record that cannot be written has the block run again.
    pub(super) fn keep(
        &self,
        name: &str,
        mut record: Record,
        moment: &Moment,
    ) -> std::io::Result<()> {
        let key = selector(name);
        let mut kept = self.store.keep(&key, &record);
        // Optional hints must never crowd the content out of a bounded record.
        if !record.made.stable.is_empty()
            && kept
                .as_ref()
                .is_err_and(|err| err.kind() == std::io::ErrorKind::FileTooLarge)
        {
            record.made.stable = Arc::default();
            kept = self.store.keep(&key, &record);
        }
        moment.wrote(name, record);
        kept
    }

    /// Writes down `why` the record of a good end could not be kept, for whoever asks why the block
    /// runs again.
    pub(super) fn leave_word(&self, name: &str, why: &std::io::Error) {
        let record = Record {
            unknown: Some(format!("its record could not be kept: {why}")),
            grant: self.grant.clone(),
            ..Record::default()
        };
        let _ = self.store.keep(&selector(name), &record);
    }

    /// Writes down that the block runs now, so that a run that is gone is cleaned up by the next
    /// one, and gives the values that it runs with.
    pub(super) fn begin(&self, name: &str, folder: &Path, moment: &Moment) -> Open {
        let block = self.block(name);
        let record = self.record(name, moment);
        let measured = record.as_ref().and_then(|r| r.folder.clone());
        let left = record.and_then(|record| record.open.clone());
        self.forget(name);
        let given = crate::requested::values(&block.request, folder);
        let open = given.clone().ok().filter(|_| !block.cleanup.is_empty());
        let _ = self.keep(
            name,
            Record {
                open,
                ..Record::default()
            },
            moment,
        );
        Open {
            left,
            given,
            folder: measured,
        }
    }

    /// The files that the block makes, with their content as it is now.
    pub(super) fn made(&self, name: &str, moment: &Moment) -> Result<Files, String> {
        let record = self.record(name, moment);
        self.outputs(name, moment, record.as_deref())
    }

    pub(super) fn outputs(
        &self,
        name: &str,
        moment: &Moment,
        prior: Option<&Record>,
    ) -> Result<Files, String> {
        moment.made(name, || {
            let prior = prior.map(|record| &record.made);
            let (names, seen) = (self.written(name, moment)?, self.seen(name, moment)?);
            files::look(self.root, (&names, &seen), prior)
        })
    }

    /// Metadata observed once for both the whole set and individual files.
    pub(super) fn seen(&self, name: &str, moment: &Moment) -> Result<Arc<files::Seen>, String> {
        moment.seen(name, || {
            files::seen(self.root, &*self.written(name, moment)?)
        })
    }

    /// The names of the files that the block makes, when all of them are there.
    pub(super) fn written(
        &self,
        name: &str,
        moment: &Moment,
    ) -> Result<Arc<BTreeSet<String>>, String> {
        moment.written(name, || self.list_written(name))
    }

    fn list_written(&self, name: &str) -> Result<BTreeSet<String>, String> {
        let writes = &self.block(name).writes;
        let found = files::list(self.root, writes, files::Caches::Count)?;
        for glob in taken(writes).filter(|glob| !files::is_glob(&glob.glob)) {
            if !found.iter().any(|path| files::covers(&glob.glob, path)) {
                return Err(format!("`{}`, which it makes, is not there", glob.glob));
            }
        }
        if found.is_empty() && !writes.is_empty() {
            return Err("none of the files that it makes is there".into());
        }
        Ok(found)
    }
}

fn selector(name: &str) -> String {
    format!("recipe v1 {name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(entries: &[(&str, &str)]) -> Files {
        Files {
            each: entries
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            ..Files::default()
        }
    }

    #[test]
    fn made_diff_records_in_place_edits_adds_removes_and_caps_names() {
        let a = files(&[("c/a.txt", "1"), ("c/b.txt", "2")]);
        assert_eq!(MadeDiff::between(&a, &a), None);

        let edited = files(&[("c/a.txt", "1"), ("c/b.txt", "9")]);
        let diff = MadeDiff::between(&a, &edited).expect("diff");
        assert_eq!(diff.from, a.content(&[]));
        assert_eq!(diff.to, edited.content(&[]));
        assert_eq!(diff.modified, vec!["c/b.txt"]);
        assert_eq!(diff.modified_count, 1);
        assert_eq!(diff.added_or_removed, 0);

        let added = files(&[("c/a.txt", "1"), ("c/b.txt", "2"), ("c/c.txt", "3")]);
        let diff = MadeDiff::between(&a, &added).expect("diff");
        assert_eq!(diff.modified_count, 0);
        assert_eq!(diff.added_or_removed, 1);

        let before: Files = Files {
            each: (0..25)
                .map(|i| (format!("c/f{i:02}.txt"), "old".into()))
                .collect(),
            ..Files::default()
        };
        let after: Files = Files {
            each: (0..25)
                .map(|i| (format!("c/f{i:02}.txt"), "new".into()))
                .collect(),
            ..Files::default()
        };
        let diff = MadeDiff::between(&before, &after).expect("diff");
        assert_eq!(diff.modified.len(), MAX_CHANGED_NAMES);
        assert_eq!(diff.modified_count, 25);
        assert_eq!(diff.added_or_removed, 0);
    }
}
