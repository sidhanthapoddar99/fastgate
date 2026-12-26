//! Whether the files that a target's own build writes stood still while the target ran.

use super::super::RunInputs;
use super::{Outputs, moved_folder};
use crate::Unkeyable;
use crate::input::InputStamp;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

impl RunInputs {
    /// Project-relative slash paths of counted inputs whose file observation (content or
    /// timestamps) moved between `self` and `now`, excluding files declared in this target's own
    /// `writes` and fastgate's config files.
    pub fn moved_counted(&self, now: &Self) -> BTreeSet<String> {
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
            if let Some(name) = fastgate_base::path::slashes(&rel) {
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

    /// The inputs with a stamp of their own that moved, in whatever way.
    fn moved_stamps<'a>(&'a self, now: &'a Self) -> impl Iterator<Item = PathBuf> + 'a {
        let of = |stamps: &'a [InputStamp], one: &InputStamp| {
            let at = stamps.binary_search_by(|stamp| stamp.key().cmp(&one.key()));
            at.ok().map(|at| &stamps[at])
        };
        let moved = self.stamps.iter().filter(move |was| {
            of(&now.stamps, was).is_none_or(|now| now != *was || !now.same_observation(was))
        });
        let new = now.stamps.iter();
        let new = new.filter(move |stamp| of(&self.stamps, stamp).is_none());
        let paths = moved
            .chain(new)
            .map(move |stamp| self.whole.stamped_at(stamp));
        paths.map(|path| path.unwrap_or_else(|outside| outside))
    }
}
