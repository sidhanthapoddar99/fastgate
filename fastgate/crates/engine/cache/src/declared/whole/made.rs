//! The files of the checkout that the target's run writes: what its steps write, and the files its
//! committed config says it alone writes again.

use super::kept::rewrites;
use crate::Unkeyable;
use crate::declared::listing::Listing;
use crate::declared::{Request, explicit};
use crate::globs::{GlobScope, literal};
use fastgate_base::path::canonical;
use fastgate_workspace::select::Pattern;
use std::path::{Path, PathBuf};

/// Whether the steps that write `made` in the project at `root` make the file at `path`.
pub fn makes(root: &Path, made: &[Pattern], path: &Path) -> Result<bool, Unkeyable> {
    Ok(maker(root, made)?(path))
}

/// [`makes`] for many files.
pub fn maker(root: &Path, made: &[Pattern]) -> Result<impl Fn(&Path) -> bool + use<>, Unkeyable> {
    let made = GlobScope::new(&explicit::with_folders(root, made))?;
    let root = root.to_owned();
    Ok(move |path: &Path| path.strip_prefix(&root).is_ok_and(|own| made.includes(own)))
}

/// What the run writes, as its config declares it. Equal ends cannot show that no other program
/// changed such a file and put it back while a test read it, so a file is let off for that only
/// where the config says who writes it.
pub(super) struct Made {
    /// What the target's steps write. They may write it again between a hit's two looks too.
    steps: Option<GlobScope>,
    steps_globs: Vec<String>,
    /// What the target alone writes again during its run, from its starting content. Only a fresh
    /// run of the target writes it, so a hit's two looks still see no write at all.
    rewrites: Option<GlobScope>,
    rewrites_globs: Vec<String>,
    /// The project's folder, where the globs begin.
    pub(super) project: PathBuf,
}

impl Made {
    pub(super) fn of(request: &Request<'_>, listing: &Listing<'_>) -> Result<Self, Unkeyable> {
        let steps = explicit::with_folders(listing.root(), request.around.made);
        let rewrites = rewrites(request);
        let steps_globs = steps.iter().map(|p| p.glob.clone()).collect();
        let rewrites_globs = rewrites.iter().map(|p| p.glob.clone()).collect();
        let scope = |globs: Vec<_>| (!globs.is_empty()).then(|| GlobScope::new(&globs));
        Ok(Self {
            steps: scope(steps).transpose()?,
            steps_globs,
            rewrites: scope(rewrites).transpose()?,
            rewrites_globs,
            project: PathBuf::from(&listing.place.repo.prefix),
        })
    }

    pub(in crate::declared) fn to_handoff(&self) -> (Vec<String>, Vec<String>) {
        (self.steps_globs.clone(), self.rewrites_globs.clone())
    }

    pub(in crate::declared) fn from_handoff(
        steps_globs: Vec<String>,
        rewrites_globs: Vec<String>,
        project: PathBuf,
        root: &Path,
    ) -> Option<Self> {
        let make = |globs: &[String]| -> Option<Option<GlobScope>> {
            if globs.is_empty() {
                return Some(None);
            }
            let patterns: Vec<Pattern> = globs
                .iter()
                .map(|glob| Pattern::in_file(glob.clone(), root))
                .collect();
            GlobScope::new(&patterns).ok().map(Some)
        };
        Some(Self {
            steps: make(&steps_globs)?,
            steps_globs,
            rewrites: make(&rewrites_globs)?,
            rewrites_globs,
            project,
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

    /// Whether the config says that the target itself writes the file at `path` again.
    pub(super) fn target_writes(&self, path: &Path) -> bool {
        self.has(&self.rewrites, path)
    }

    /// Whether the config names steps, and not the target, as the writers of the file at `path`.
    pub(super) fn by_steps_alone(&self, path: &Path) -> bool {
        self.in_steps(path) && !self.has(&self.rewrites, path)
    }

    /// Whether a step may make or remove a name in `folder`, because one of its outputs is or lies
    /// there. The folder is named below the checkout's `top` by its place behind every link, as its
    /// stamp is, and an output may lead there through one.
    pub(super) fn steps_make_in(&self, top: &Path, folder: &Path) -> bool {
        let (Some(steps), Ok(own)) = (&self.steps, folder.strip_prefix(&self.project)) else {
            return false;
        };
        let leads_in = |glob: &String| {
            let real = canonical(top.join(&self.project).join(literal(glob)));
            real.is_ok_and(|real| real.starts_with(top.join(folder)))
        };
        // Every output lies below the project's own folder.
        own.as_os_str().is_empty()
            || steps.can_contain(own)
            || steps.includes(own)
            || self.steps_globs.iter().any(leads_in)
    }

    pub(super) fn has_steps(&self) -> bool {
        self.steps.is_some()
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
