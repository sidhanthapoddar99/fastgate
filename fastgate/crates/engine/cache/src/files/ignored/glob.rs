//! The globs and folders of a [`Wanted`], for paths relative to the checkout's top.

use super::Wanted;
use crate::Unkeyable;
use crate::globs::{GlobScope, literal, named};
use fastgate_workspace::boundary::{Scope, Tracking};
use fastgate_workspace::config::FastIgnore;
use fastgate_workspace::select::Pattern;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(crate) struct Globs {
    project: PathBuf,
    scope: Option<Scope>,
    also: GlobScope,
    reads: GlobScope,
    whole: Vec<PathBuf>,
    /// The part of each glob before its first wildcard, and each whole folder.
    starts: Vec<PathBuf>,
    /// The reads and the rewrites that spell out a name, by [`named`].
    naming: Vec<(GlobScope, GlobScope)>,
}

impl Globs {
    pub(crate) fn of(wanted: &Wanted, scope: Option<Scope>) -> Result<Self, Unkeyable> {
        let globs = wanted.also.iter().chain(&wanted.reads);
        let starts = globs
            .clone()
            .map(|pattern| wanted.project.join(literal(&pattern.glob)));
        let starts = starts.filter(|start| *start != wanted.project);
        let mut naming = BTreeMap::<Vec<String>, Vec<Pattern>>::new();
        for pattern in globs {
            naming
                .entry(named(pattern))
                .or_default()
                .push(pattern.clone());
        }
        naming.remove(&Vec::new());
        let naming = naming.into_iter().map(|(names, globs)| {
            let source = &globs[0].source;
            let names = names.into_iter().map(|glob| Pattern {
                glob,
                source: source.clone(),
            });
            let names: Vec<_> = names.collect();
            Ok((GlobScope::new(&names)?, GlobScope::new(&globs)?))
        });
        Ok(Self {
            project: wanted.project.clone(),
            scope,
            also: GlobScope::new(&wanted.also)?,
            reads: GlobScope::new(&wanted.reads)?,
            whole: wanted.whole.clone(),
            starts: starts.chain(wanted.whole.iter().cloned()).collect(),
            naming: naming.collect::<Result<_, Unkeyable>>()?,
        })
    }

    pub(super) fn read_folder(&self, path: &Path) -> bool {
        path.strip_prefix(&self.project)
            .is_ok_and(|own| self.reads.can_contain(own) || self.reads.includes(own))
    }

    pub(super) fn into_reads(self) -> (PathBuf, GlobScope) {
        (self.project, self.reads)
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
        self.inside(path)
            .is_some_and(|own| self.reads.includes(own))
            || self.named_besides_reads(path)
    }

    /// Whether a cache folder counts: a glob spells it out, or something besides a read's wildcard
    /// names it. A cache holds nothing a test needs, so `app/**` does not open Python's
    /// `__pycache__`, whose bytecode the source beside it decides, and which Python never loads
    /// without that source.
    pub(super) fn opens_cache(&self, folder: &str) -> bool {
        self.spells(folder) || self.named_besides_reads(folder)
    }

    /// A rewrite, the boundary's own include or a whole folder names the path.
    fn named_besides_reads(&self, path: &str) -> bool {
        let globs = |path: &Path| {
            self.also.includes(path)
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

    /// An explicit read may use a folder alias. A linked tree added by
    /// the walk itself must not recursively enlist every alias inside it.
    pub(super) fn declared(&self, path: &str, dir: bool) -> bool {
        self.inside(path).is_some_and(|own| {
            self.also.includes(own)
                || self.reads.includes(own)
                || dir && (self.also.can_contain(own) || self.reads.can_contain(own))
        })
    }

    /// Whether the config names `path` although a line of `rules` leaves it out. The line says that
    /// no check reads what it names, so only a glob that spells that out takes it back: `logs/**`
    /// and `**/logs/*.txt` do for a folder `logs`, and `**` never does. Where the line leaves out
    /// all that a folder holds, the folder's own name is enough. A glob that spells it out
    /// justifies entering a folder, never retaining an unrelated file inside it.
    pub(crate) fn lifts(&self, path: &str, dir: bool, rules: &FastIgnore) -> bool {
        let at = Path::new(path);
        let parts = at.ancestors().filter(|part| !part.as_os_str().is_empty());
        let left_out = parts
            .filter(|part| rules.skips(part, dir || *part != at))
            .last();
        let around = left_out.and_then(Path::parent);
        let around = around.filter(|folder| rules.skips_all_in(folder));
        let spelled = |names: &GlobScope| {
            let mut places = left_out.into_iter().chain(around);
            places.any(|place| {
                let own = place.strip_prefix(&self.project);
                own.is_ok_and(|own| names.matches(own))
            })
        };
        let covers = |globs: &GlobScope| {
            self.inside(path)
                .is_some_and(|own| globs.includes(own) || dir && globs.can_contain(own))
        };
        let mut naming = self.naming.iter();
        naming.any(|(names, globs)| covers(globs) && spelled(names))
            || self
                .whole
                .iter()
                .any(|folder| at.starts_with(folder) || dir && folder.starts_with(at))
    }
}
