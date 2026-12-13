//! The files of the checkout that a target's own steps write.

use crate::Unkeyable;
use crate::declared::listing::Listing;
use crate::declared::{Request, explicit};
use crate::globs::GlobScope;
use std::path::{Path, PathBuf};

/// What the steps before a target write. Such a file counts by its content alone, because a step
/// writes it again on each run.
pub(super) struct Made {
    /// `None` when no step says what it writes.
    globs: Option<GlobScope>,
    /// The project's folder, where the globs begin.
    project: PathBuf,
}

impl Made {
    pub(super) fn of(request: &Request<'_>, listing: &Listing<'_>) -> Result<Self, Unkeyable> {
        let made = explicit::with_folders(listing.root(), request.around.made);
        Ok(Self {
            globs: (!made.is_empty())
                .then(|| GlobScope::new(&made))
                .transpose()?,
            project: PathBuf::from(&listing.place.repo.prefix),
        })
    }

    pub(super) fn nothing(&self) -> bool {
        self.globs.is_none()
    }

    pub(super) fn holds(&self, path: &Path) -> bool {
        let own = path.strip_prefix(&self.project);
        let made = |globs: &GlobScope| own.is_ok_and(|path| globs.includes(path));
        self.globs.as_ref().is_some_and(made)
    }
}
