//! The globs and folders of a [`Wanted`], for paths relative to the checkout's top.

use super::{Wanted, excluded};
use crate::Unkeyable;
use crate::globs::{GlobScope, literal};
use fastgate_workspace::boundary::{Scope, Tracking};

use std::path::{Path, PathBuf};

pub(super) struct Globs {
    project: PathBuf,
    scope: Option<Scope>,
    also: GlobScope,
    reads: GlobScope,
    whole: Vec<PathBuf>,
    /// The part of each glob before its first wildcard, and each whole folder.
    starts: Vec<PathBuf>,
}

impl Globs {
    pub(super) fn of(wanted: &Wanted, scope: Option<Scope>) -> Result<Self, Unkeyable> {
        let globs = wanted.also.iter().chain(&wanted.reads);
        let starts = globs.map(|pattern| wanted.project.join(literal(&pattern.glob)));
        let starts = starts.filter(|start| *start != wanted.project);
        Ok(Self {
            project: wanted.project.clone(),
            scope,
            also: GlobScope::new(&wanted.also)?,
            reads: GlobScope::new(&wanted.reads)?,
            whole: wanted.whole.clone(),
            starts: starts.chain(wanted.whole.iter().cloned()).collect(),
        })
    }

    fn inside<'p>(&self, path: &'p str) -> Option<&'p Path> {
        Path::new(path).strip_prefix(&self.project).ok()
    }

    pub(super) fn scoped(&self) -> bool {
        self.scope.is_some()
    }

    /// Git ignores every path this walk meets, so the whole built-in list applies to it.
    pub(super) fn file(&self, path: &str) -> bool {
        let own = self.inside(path).and_then(Path::to_str);
        let counts = |scope: &Scope| {
            self.named(path) || own.is_some_and(|name| scope.matches(name, Tracking::Untracked))
        };
        self.scope.as_ref().is_none_or(counts)
    }

    pub(super) fn folder(&self, path: &str) -> bool {
        let own = self.inside(path).and_then(Path::to_str);
        self.scope.as_ref().is_none_or(|scope| {
            self.named(path)
                || self.below(path)
                || self.project.starts_with(path)
                || own.is_some_and(|name| scope.may_contain(name))
        })
    }

    /// The config names the path or a folder above it, or a link leads there.
    pub(super) fn named(&self, path: &str) -> bool {
        let globs = |path: &Path| {
            self.also.includes(path)
                || self.reads.includes(path)
                || self.scope.as_ref().is_some_and(|scope| {
                    path.to_str()
                        .is_some_and(|name| scope.explicitly_includes(name))
                })
        };
        let in_whole = |folder: &PathBuf| Path::new(path).starts_with(folder);
        self.inside(path).is_some_and(globs) || self.whole.iter().any(in_whole)
    }

    /// Something below the folder may be named.
    pub(super) fn below(&self, folder: &str) -> bool {
        let globs = |path: &Path| {
            self.also.can_contain(path)
                || self.reads.can_contain(path)
                || self
                    .scope
                    .as_ref()
                    .is_some_and(|scope| path.to_str().is_some_and(|name| scope.may_include(name)))
        };
        let holds = |whole: &PathBuf| whole.starts_with(folder);
        self.inside(folder).is_some_and(globs) || self.whole.iter().any(holds)
    }

    /// A glob spells out the folder's path, so it means this folder and not any that fits. Only
    /// such a glob looks into a cache or a package folder: `**/*.json` would count a hundred
    /// thousand files that nobody thought of.
    pub(super) fn spells(&self, folder: &str) -> bool {
        self.starts.iter().any(|start| start.starts_with(folder))
            || self
                .inside(folder)
                .and_then(Path::to_str)
                .is_some_and(|path| {
                    self.scope
                        .as_ref()
                        .is_some_and(|scope| scope.may_include(path))
                })
    }

    /// The path counts although `exclude` takes one of its names out, because the config names it
    /// more closely.
    pub(super) fn lifts(
        &self,
        path: &str,
        exclude: &fastgate_workspace::config::FastIgnore,
    ) -> bool {
        let also = |path| self.also.includes(path) || self.also.can_contain(path);
        let at = Path::new(path);
        let near = |start: &PathBuf| at.starts_with(start) || start.starts_with(at);
        let mut starts = self
            .starts
            .iter()
            .filter(|start| excluded(exclude, start) || exclude.skips(start, true));
        self.inside(path).is_some_and(also) || starts.any(near)
    }
}
