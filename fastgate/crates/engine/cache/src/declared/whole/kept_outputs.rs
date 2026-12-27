//! Whether the files that a target's own build writes stood still while the target ran.

use super::super::RunInputs;
use super::{Outputs, moved_folder};
use crate::Unkeyable;
use crate::input::InputStamp;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Updated counted checkout files and paths whose observations moved since the pre-build look.
type RefreshedCounted = (BTreeMap<String, [u8; 32]>, BTreeSet<String>);

impl RunInputs {
    /// Re-checks checkout counted files against `self` right before reusing kept program passes.
    /// Returns `Ok(None)` when nothing changed (the fast path when `Files::later` sees no move and
    /// all counted ignored entries keep their revision), or `Ok(Some((now_files, moved)))`
    /// otherwise.
    pub fn refresh_counted(&self, until: Instant) -> Result<Option<RefreshedCounted>, Unkeyable> {
        let later = self.whole.kept.files.later(until)?;
        let root = self.whole.kept.files.root();
        let prefix = self.whole.kept.files.prefix();
        let mut moved = BTreeSet::new();
        for repo_rel in self.whole.ignored.moved_counted_since(root) {
            if self.whole.made.target_writes(Path::new(&repo_rel)) {
                continue;
            }
            let rel = crate::declared::from_project(Path::new(&repo_rel), prefix);
            if let Some(name) = fastgate_base::path::slashes(&rel) {
                moved.insert(name);
            }
        }
        let Some((later, _)) = later else {
            if moved.is_empty() {
                return Ok(None);
            }
            let out = self
                .counted_files()
                .ok_or_else(|| Unkeyable::new("counted files could not be read".into()))?;
            return Ok(Some((out, moved)));
        };
        let mut out = later
            .counted_rows(|path| self.whole.opens(path))
            .ok_or_else(|| Unkeyable::new("counted files could not be read".into()))?;
        for (repo_rel, digest) in self.whole.ignored.counted_files() {
            let rel = crate::declared::from_project(Path::new(repo_rel), prefix);
            if let Some(name) = fastgate_base::path::slashes(&rel) {
                out.insert(name, *digest);
            }
        }
        for path in later
            .moved_since(&self.whole.kept.files)
            .into_iter()
            .filter(|path| self.whole.opens(path))
        {
            if self.whole.made.target_writes(&path) {
                continue;
            }
            let rel = crate::declared::from_project(&path, prefix);
            if fastgate_workspace::config::is_config_file(&rel) {
                continue;
            }
            if let Some(name) = fastgate_base::path::slashes(&rel) {
                moved.insert(name);
            }
        }
        Ok(Some((out, moved)))
    }

    /// Project-relative slash paths of counted inputs whose file observation (content or
    /// timestamps) moved between `self` and `now`, excluding files declared in this target's own
    /// `writes` and fastgate's config files.
    pub fn moved_counted(&self, now: &Self) -> BTreeSet<String> {
        self.counted_changes(now, |_, _| true)
    }

    /// A failure can be for older code when a file changed or went away. New files
    /// and new timestamps still affect reuse, but cannot establish that about a failure.
    pub fn edited_counted(&self, now: &Self) -> BTreeSet<String> {
        self.counted_changes(now, |path, relative| {
            use crate::files::Kind;
            if self.whole.opens(path)
                && let Some(was) = self.whole.kept.files.file(path)
            {
                let later = &now.whole.kept.files;
                return match later.file(path) {
                    None => was.kind != Kind::Absent && !later.lists(path),
                    Some(file) if file.kind == Kind::Absent => was.kind != Kind::Absent,
                    Some(file) => {
                        matches!(was.kind, Kind::File | Kind::Link | Kind::Blob)
                            && file.digest != was.digest
                    }
                };
            }
            let ignored = &self.whole.ignored;
            if let Some(name) = fastgate_base::path::slashes(path)
                && let Some(was) = ignored.counted_files().get(&name)
            {
                return ignored.answers_for(path)
                    && Some(was) != now.whole.ignored.counted_files().get(&name);
            }
            let start = self
                .stamps
                .partition_point(|stamp| stamp.key().0 < relative);
            self.stamps[start..]
                .iter()
                .take_while(|stamp| stamp.key().0 == relative)
                .any(|stamp| {
                    stamp.had_content()
                        && now
                            .stamp(stamp)
                            .is_none_or(|s| s.digest() != stamp.digest())
                })
        })
    }

    fn counted_changes(&self, now: &Self, keep: impl Fn(&Path, &Path) -> bool) -> BTreeSet<String> {
        let prefix = self.whole.kept.files.prefix();
        let (was, is) = (&self.whole.ignored, &now.whole.ignored);
        let listed = now
            .whole
            .kept
            .files
            .moved_since(&self.whole.kept.files)
            .into_iter()
            .filter(|path| self.whole.opens(path) || now.whole.opens(path));
        let mut moved = BTreeSet::new();
        for path in listed.chain(was.moved(is)).chain(self.moved_stamps(now)) {
            if self.whole.made.target_writes(&path) {
                continue;
            }
            let rel = crate::declared::from_project(&path, prefix);
            if fastgate_workspace::config::is_config_file(&rel) {
                continue;
            }
            if keep(&path, &rel)
                && let Some(name) = fastgate_base::path::slashes(&rel)
            {
                moved.insert(name);
            }
        }
        moved
    }

    /// Refuses a pass when something wrote a file that the build makes, or moved a folder that holds
    /// one, between this look, where the target started, and the look `now` after it. The target can
    /// have read what was there meanwhile.
    pub fn verify_outputs_kept(
        &self,
        now: &Self,
        out: &mut Outputs,
        visible: &dyn Fn(&Path) -> Option<String>,
    ) -> Result<(), Unkeyable> {
        if !self.whole.made.has_build() {
            return Ok(());
        }
        let (was, is) = (&self.whole.ignored, &now.whole.ignored);
        if was.moved_read_parents(is).next().is_some() {
            return Err(moved_folder());
        }
        let files = now.whole.kept.files.moved_since(&self.whole.kept.files);
        let files = files.into_iter();
        let listed = files.filter(|path| self.whole.opens(path) || now.whole.opens(path));
        for path in listed.chain(was.moved(is)).chain(self.moved_stamps(now)) {
            if self.whole.made.by_build_alone(&path) {
                out.put_back.add(path);
            }
        }
        self.whole.refuse_put_back(out, visible)
    }

    fn stamp(&self, one: &InputStamp) -> Option<&InputStamp> {
        let at = self
            .stamps
            .binary_search_by(|stamp| stamp.key().cmp(&one.key()));
        at.ok().map(|at| &self.stamps[at])
    }

    /// The inputs with a stamp of their own that moved, in whatever way.
    fn moved_stamps<'a>(&'a self, now: &'a Self) -> impl Iterator<Item = PathBuf> + 'a {
        let moved = self.stamps.iter().filter(move |was| {
            now.stamp(was)
                .is_none_or(|now| now != *was || !now.same_observation(was))
        });
        let new = now.stamps.iter();
        let new = new.filter(move |stamp| self.stamp(stamp).is_none());
        let paths = moved
            .chain(new)
            .map(move |stamp| self.whole.stamped_at(stamp));
        paths.map(|path| path.unwrap_or_else(|outside| outside))
    }
}
