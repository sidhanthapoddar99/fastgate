//! The files of the checkout that the target's run writes: what its steps write, and the files its
//! committed config says it alone writes again.

use super::kept::rewrites;
use crate::Unkeyable;
use crate::declared::listing::Listing;
use crate::declared::{Request, explicit};
use crate::globs::GlobScope;
use std::path::{Path, PathBuf};

/// What the run writes, as its config declares it. Equal ends cannot show that no other program
/// changed such a file and put it back while a test read it, so a file is let off for that only
/// where the config says who writes it.
pub(super) struct Made {
    /// What the target's steps write. They may write it again between a hit's two looks too.
    steps: Option<GlobScope>,
    /// What the target alone writes again during its run, from its starting content. Only a fresh
    /// run of the target writes it, so a hit's two looks still see no write at all.
    rewrites: Option<GlobScope>,
    /// The project's folder, where the globs begin.
    project: PathBuf,
}

impl Made {
    pub(super) fn of(request: &Request<'_>, listing: &Listing<'_>) -> Result<Self, Unkeyable> {
        let steps = explicit::with_folders(listing.root(), request.around.made);
        let scope = |globs: Vec<_>| (!globs.is_empty()).then(|| GlobScope::new(&globs));
        Ok(Self {
            steps: scope(steps).transpose()?,
            rewrites: scope(rewrites(request)).transpose()?,
            project: PathBuf::from(&listing.place.repo.prefix),
        })
    }

    pub(super) fn nothing(&self) -> bool {
        self.steps.is_none() && self.rewrites.is_none()
    }

    /// Whether the config says that the run writes the file at `path`.
    pub(super) fn holds(&self, path: &Path) -> bool {
        self.in_steps(path) || self.has(&self.rewrites, path)
    }

    /// Whether the file at `path` may have been written again with what it held: by a step at any
    /// time, or by the target's own fresh run, which `publishing` says this comparison follows.
    pub(super) fn may_write(&self, path: &Path, publishing: bool) -> bool {
        self.in_steps(path) || publishing && self.has(&self.rewrites, path)
    }

    fn in_steps(&self, path: &Path) -> bool {
        self.has(&self.steps, path)
    }

    fn has(&self, globs: &Option<GlobScope>, path: &Path) -> bool {
        let own = path.strip_prefix(&self.project);
        let made = |globs: &GlobScope| own.is_ok_and(|path| globs.includes(path));
        globs.as_ref().is_some_and(made)
    }
}
