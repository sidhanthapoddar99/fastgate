//! What the watch on ignored files nobody named adds to a pass, or why the run stores none.
//!
//! A file a role already claims is left alone: an input of the key, a tool's stamp, a file the
//! build read, fastgate's own state. Of the rest, a file a test read that changed during the run
//! keeps this run's pass from being stored, because the pass would hold for bytes the file no
//! longer holds. A file opened and unchanged gets a stamp of its content, which can only make the
//! pass harder to reuse. Nothing here deletes an earlier pass.

use fastgate_base::fs::inspect::Identity;
use fastgate_base::ignored::{READ_BYTES, READ_FILES};
use fastgate_cache::input::InputStamp;
use fastgate_reuse::observe::{Gap, Observed};
use std::path::{Path, PathBuf};

/// What the target's look before its run knew.
pub(super) struct View<'a> {
    pub(super) redactor: &'a crate::process::redact::Redactor,
    /// The checkout's top, which the ignored entries are relative to.
    pub(super) root: &'a Path,
    /// The ignored entries the key leaves out, sorted, relative to `root`.
    pub(super) uncovered: &'a [PathBuf],
    /// Whether a role already claims the file at an absolute path.
    pub(super) claims: &'a dyn Fn(&Path) -> bool,
}

#[derive(Debug, Default)]
pub(super) struct Concluded {
    pub(super) stamps: Vec<InputStamp>,
    /// Each stamped file, relative to the checkout's top, with the revision its stamp was read at.
    pub(super) learned: Vec<(PathBuf, Identity)>,
    /// Why this run stores no pass.
    pub(super) withhold: Option<String>,
    /// The file a test read that changed during the run, relative to the checkout's top, and the
    /// name that `[cache] exclude` takes to leave it out.
    pub(super) changed: Option<(PathBuf, String)>,
    /// What the pass checks now that it did not before.
    pub(super) stamped: Option<Stamped>,
    pub(super) gaps: Vec<Gap>,
}

/// The opened ignored files the pass now answers for.
#[derive(Debug, Default)]
pub(super) struct Stamped {
    /// The first, relative to the checkout's top, and its `[cache] exclude` name.
    pub(super) first: PathBuf,
    pub(super) name: String,
    /// How many carry a stamp.
    pub(super) count: usize,
    /// Files fastgate never reads, which the pass cannot check.
    pub(super) private: Vec<PathBuf>,
    /// Files past the bound, which the pass does not check.
    pub(super) left_out: usize,
}

/// The most opened files whose content a pass takes, and their bytes.
#[derive(Clone, Copy)]
pub(super) struct Bound {
    pub(super) files: usize,
    pub(super) bytes: u64,
}

pub(super) const BOUND: Bound = Bound {
    files: READ_FILES,
    bytes: READ_BYTES,
};

pub(super) fn conclude(observed: Observed, view: &View<'_>, bound: Bound) -> Concluded {
    let Observed {
        stable,
        changed,
        before,
        gaps,
        ..
    } = observed;
    if let Some(path) = changed.iter().find_map(|path| view.unclaimed(path)) {
        return Concluded {
            withhold: Some(format!(
                "{} was read and changed during the command, so no pass is stored",
                view.redactor.ignored_description(&path)
            )),
            changed: Some((path.clone(), view.exclude_name(&path))),
            gaps,
            ..Concluded::default()
        };
    }
    let opened: Vec<PathBuf> = stable
        .iter()
        .filter_map(|path| view.unclaimed(path))
        .collect();
    let mut done = stamp_all(&opened, view, before, bound);
    done.gaps = gaps;
    done
}

/// Stamps each of `opened`, relative to the checkout's top, until the bound is spent. A file that
/// is not the one the watch found unchanged stores no pass and drops every stamp.
fn stamp_all(opened: &[PathBuf], view: &View<'_>, before: (i64, i64), bound: Bound) -> Concluded {
    let mut done = Concluded::default();
    let Some(first) = opened.first() else {
        return done;
    };
    let mut stamped = Stamped {
        first: first.clone(),
        name: view.exclude_name(first),
        ..Stamped::default()
    };
    let mut budget = bound;
    for relative in opened {
        if fastgate_base::forbidden(relative) {
            stamped.private.push(relative.clone());
            continue;
        }
        match record(&view.root.join(relative), before, &mut budget) {
            Ok(Some((stamp, was))) => {
                done.stamps.push(stamp);
                done.learned.push((relative.clone(), was));
                stamped.count += 1;
            }
            Ok(None) => stamped.left_out += 1,
            Err(()) => {
                done.stamps.clear();
                done.learned.clear();
                done.withhold = Some(format!(
                    "{} that a test opened changed while fastgate recorded it, so no pass is stored",
                    view.redactor.ignored_description(relative)
                ));
                return done;
            }
        }
    }
    done.stamped = Some(stamped);
    done
}

impl View<'_> {
    /// `path` relative to the checkout's top, unless a role claims it.
    fn unclaimed(&self, path: &Path) -> Option<PathBuf> {
        if (self.claims)(path) {
            return None;
        }
        path.strip_prefix(self.root).ok().map(Path::to_owned)
    }

    fn exclude_name(&self, relative: &Path) -> String {
        exclude_name(self.uncovered, relative)
    }
}

/// The name `[cache] exclude` takes to leave `relative` out: that of the ignored entry of
/// `uncovered`, sorted, that it lies in, which is the file itself for an entry that is one file.
pub(super) fn exclude_name(uncovered: &[PathBuf], relative: &Path) -> String {
    let entry = relative.ancestors().find(|entry| {
        uncovered
            .binary_search_by(|known| known.as_path().cmp(entry))
            .is_ok()
    });
    let entry = entry.unwrap_or(relative);
    let name = entry.file_name().unwrap_or(entry.as_os_str());
    name.to_string_lossy().into_owned()
}

/// A stamp of the file at `path`, checked against the watch's bound in time before and after the
/// one read that makes it, with the file's revision. `Ok(None)` once the bound in files or bytes is
/// spent; `Err` when the file is not the one the watch found unchanged.
fn record(
    path: &Path,
    before: (i64, i64),
    budget: &mut Bound,
) -> Result<Option<(InputStamp, Identity)>, ()> {
    let was = Identity::of_plain_file(path).ok_or(())?;
    if was.changed().is_none_or(|changed| changed >= before) {
        return Err(());
    }
    if budget.files == 0 || was.size() > budget.bytes {
        budget.files = 0;
        return Ok(None);
    }
    budget.files -= 1;
    budget.bytes -= was.size();
    let stamp = stamp_unchanged(path, &was)?;
    Ok(Some((stamp, was)))
}

/// A stamp of the file at `path`, read while it stays at the revision `was`.
pub(super) fn stamp_unchanged(path: &Path, was: &Identity) -> Result<InputStamp, ()> {
    let (stamp, digest) = InputStamp::compiled_file(path.to_owned()).map_err(|_| ())?;
    if digest.is_none() || Identity::of_plain_file(path).as_ref() != Some(was) {
        return Err(());
    }
    Ok(stamp)
}

#[cfg(test)]
mod tests;
