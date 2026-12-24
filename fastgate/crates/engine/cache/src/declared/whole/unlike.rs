//! Whether the inputs of a target still are what the steps that ran before it may have read.

use super::super::RunInputs;
use super::{Outputs, Whole, moved_folder};
use crate::Unkeyable;
use crate::files::HEAD_LOG;
use crate::input::InputStamp;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// An input that a step may have read as something else than it is now.
#[derive(Debug, PartialEq, Eq)]
pub struct Unlike {
    /// Relative to the checkout's top, or absolute outside it. `None` for Git's HEAD, and when no
    /// single file tells the difference.
    pub path: Option<PathBuf>,
    /// Whether it holds something else now. If not, it was only written again, and nobody can say
    /// what it held in between.
    pub changed: bool,
    /// Whether the config says that a step writes it.
    pub made: bool,
}

impl RunInputs {
    /// An input that a step may have read otherwise than the later look `now` found it. One that
    /// changed wins over one that was written again.
    ///
    /// With `between` the steps ran between the two looks. A file that was only written again
    /// counts then, unless the config says that a step writes it. Without it the steps had ended,
    /// and only what an input holds counts. `named` says whether a step names an ignored file
    /// among its `inputs`. The other ones do not count here: the key of a target behind a step
    /// that names nothing holds them all, as they were right after the steps.
    pub fn unlike(
        &self,
        now: &Self,
        between: bool,
        named: &dyn Fn(&Path) -> bool,
    ) -> Option<Unlike> {
        let mut again = None;
        let (was, is) = (&self.whole.kept.files, &now.whole.kept.files);
        let files = match Arc::ptr_eq(was, is) {
            true => Vec::new(),
            false => is.moved_since(was),
        };
        let head = files.iter().any(|path| path == Path::new(HEAD_LOG));
        let listed = self.whole.listed_moves(&now.whole, files);
        let ignored = self.whole.ignored_moves(&now.whole, named);
        let stamped = self.stamp_moves(now, between, named);
        for (path, changed) in listed.chain(ignored).chain(stamped) {
            let made = self.whole.made.may_write(&path, false);
            if changed || between && !made {
                let path = Some(path);
                let found = Unlike {
                    path,
                    changed,
                    made,
                };
                if changed {
                    return Some(found);
                }
                again.get_or_insert(found);
            }
        }
        let whole = |changed| Unlike {
            path: None,
            changed,
            made: false,
        };
        if self.whole.files() != now.whole.files() {
            return Some(whole(true));
        }
        // Another HEAD tells that files may have come and gone.
        again.or_else(|| (between && head).then(|| whole(false)))
    }

    /// Whether nothing moved until the later look `now`, between which steps ran, but ignored files
    /// that the config says a step makes, and the folders that hold them.
    pub fn moved_by_steps_alone(&self, now: &Self) -> bool {
        let (made, top) = (&self.whole.made, self.whole.kept.files.root());
        let (was, is) = (&self.whole.ignored, &now.whole.ignored);
        let mut folders = was.moved_read_parents(is);
        folders.all(|folder| made.steps_make_in(top, folder))
            && self
                .unlike(now, true, &|path| !made.may_write(path, false))
                .is_none()
    }

    /// Refuses a pass when something wrote a step's output, or moved a folder that holds one, between
    /// this look, after which no step ran, and the look `now` after the target. The target can have
    /// read what was there meanwhile.
    pub fn verify_outputs_kept(
        &self,
        now: &Self,
        out: &mut Outputs,
        visible: &dyn Fn(&Path) -> Option<String>,
    ) -> Result<(), Unkeyable> {
        if !self.whole.made.has_steps() {
            return Ok(());
        }
        let (was, is) = (&self.whole.ignored, &now.whole.ignored);
        if was.moved_read_parents(is).next().is_some() {
            return Err(moved_folder());
        }
        let files = now.whole.kept.files.moved_since(&self.whole.kept.files);
        let listed = self.whole.listed_moves(&now.whole, files);
        let ignored = self.whole.ignored_moves(&now.whole, &|_| true);
        let stamped = self.stamp_moves(now, true, &|_| true);
        for (path, _) in listed.chain(ignored).chain(stamped) {
            if self.whole.made.by_steps_alone(&path) {
                out.put_back.add(path);
            }
        }
        self.whole.refuse_put_back(out, visible)
    }

    /// The inputs with a stamp of their own that moved, each with whether its content did.
    fn stamp_moves<'a>(
        &'a self,
        now: &'a Self,
        between: bool,
        named: &'a dyn Fn(&Path) -> bool,
    ) -> impl Iterator<Item = (PathBuf, bool)> + 'a {
        let of = |stamps: &'a [InputStamp], one: &InputStamp| {
            let at = stamps.binary_search_by(|stamp| stamp.key().cmp(&one.key()));
            at.ok().map(|at| &stamps[at])
        };
        let moved = self.stamps.iter().filter_map(move |was| {
            let now = of(&now.stamps, was);
            let changed = now != Some(was);
            let moved = changed || now.is_some_and(|now| !now.same_observation(was));
            moved.then_some((was, changed))
        });
        let new = now.stamps.iter();
        let new = new.filter(move |stamp| of(&self.stamps, stamp).is_none());
        let moved = moved.chain(new.map(|stamp| (stamp, true)));
        let files = &self.whole.kept.files;
        moved.filter_map(move |(stamp, changed)| {
            // A tool that Git ignores is as any other ignored file while the steps run.
            let counts = |own: &Path| !between || files.lists(own) || named(own);
            match self.whole.stamped_at(stamp) {
                Ok(own) => counts(&own).then_some((own, changed)),
                Err(outside) => Some((outside, changed)),
            }
        })
    }
}

impl Whole {
    /// The files of either key among `moved`, each with whether its content is another one.
    fn listed_moves<'a>(
        &'a self,
        now: &'a Self,
        moved: Vec<PathBuf>,
    ) -> impl Iterator<Item = (PathBuf, bool)> + 'a {
        let (was, is) = (&self.kept.files, &now.kept.files);
        let moved = moved.into_iter();
        let moved = moved.filter(|path| self.opens(path) || now.opens(path));
        moved.map(|path| {
            let changed = was.file(&path) != is.file(&path);
            (path, changed)
        })
    }

    /// The ignored files of either key that moved and that `named` accepts, each with whether its
    /// content did.
    fn ignored_moves<'a>(
        &'a self,
        now: &'a Self,
        named: &'a dyn Fn(&Path) -> bool,
    ) -> impl Iterator<Item = (PathBuf, bool)> + 'a {
        let moved = self.ignored.moved(&now.ignored).into_iter();
        moved.filter(|path| named(path)).map(|path| {
            let changed = self.ignored.changed(&now.ignored, &path);
            (path, changed)
        })
    }
}
