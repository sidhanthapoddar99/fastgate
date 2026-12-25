//! Enumerate globs and literal inputs, for the inputs that a command names.

use super::{
    boundary::{children, verify_repo_prefix},
    refusal,
};
use crate::Unkeyable;
use crate::globs::GlobScope;
use crate::probe;
use fastgate_base::forbidden;
use fastgate_workspace::select::{Pattern, chosen};
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
    time::Instant,
};

const MAX_VISITS: usize = 100_000;

/// Match explicit inputs even after a checkout stops being the current project.
/// A cleanup must verify the same inputs without loading another project's config.
pub fn explicit_inputs(
    root: &Path,
    patterns: &[Pattern],
    until: Instant,
    private: Option<&Path>,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let mut walk = Walk {
        root,
        until,
        visits: 0,
        private,
    };
    walk.paths(&with_folders(root, patterns))
}

/// `patterns`, with each one that names a folder read as every file below it.
pub(super) fn with_folders(root: &Path, patterns: &[Pattern]) -> Vec<Pattern> {
    let whole = |pattern: &Pattern| {
        let mut pattern = pattern.clone();
        if root.join(&pattern.glob).is_dir() {
            pattern.glob = format!("{}/**", pattern.glob.trim_end_matches('/'));
        }
        pattern
    };
    patterns.iter().map(whole).collect()
}

struct Walk<'a> {
    root: &'a Path,
    until: Instant,
    visits: usize,
    /// A folder that no input lies in, whatever the globs say.
    private: Option<&'a Path>,
}

impl Walk<'_> {
    fn paths(&mut self, patterns: &[Pattern]) -> Result<BTreeSet<PathBuf>, Unkeyable> {
        let mut found = BTreeSet::new();
        for input in patterns {
            if crate::globs::pattern(&input.glob) {
                let prefix = chosen::start(&input.glob);
                let matcher = GlobScope::new(std::slice::from_ref(input))?;
                self.scan(self.root.join(prefix), &matcher, &mut found)?;
            } else {
                let path = PathBuf::from(&input.glob);
                verify_relative(&path)?;
                if !self.is_private(&path) {
                    found.insert(path);
                }
            }
        }
        Ok(found)
    }

    fn is_private(&self, path: &Path) -> bool {
        self.private.is_some_and(|folder| path.starts_with(folder))
    }

    fn scan(
        &mut self,
        start: PathBuf,
        matcher: &GlobScope,
        found: &mut BTreeSet<PathBuf>,
    ) -> Result<(), Unkeyable> {
        let relative = start
            .strip_prefix(self.root)
            .map_err(|_| refusal("a declared input is outside the project"))?;
        if self.is_private(relative) {
            return Ok(());
        }
        verify_relative(relative)?;
        verify_repo_prefix(self.root, relative)?;
        let mut directories = vec![start];
        while let Some(dir) = directories.pop() {
            self.check_budget()?;
            let relative = dir
                .strip_prefix(self.root)
                .map_err(|_| refusal("a declared input is outside the project"))?;
            verify_relative(relative)?;
            let Some(children) = children(self.root, &dir)? else {
                continue;
            };
            for child in children {
                self.check_budget()?;
                let child = child
                    .map_err(|_| refusal("an input glob's directory entry could not be read"))?;
                self.visit(&child, matcher, &mut directories, found)?;
            }
        }
        Ok(())
    }

    fn visit(
        &self,
        child: &fs::DirEntry,
        matcher: &GlobScope,
        directories: &mut Vec<PathBuf>,
        found: &mut BTreeSet<PathBuf>,
    ) -> Result<(), Unkeyable> {
        let path = child.path();
        let relative = path
            .strip_prefix(self.root)
            .expect("a checked directory child");
        if child.file_name() == ".git" || self.is_private(relative) || forbidden(relative) {
            return Ok(());
        }
        if relative.to_str().is_none() {
            return Err(refusal("an input glob encountered a non-UTF-8 path"));
        }
        let may_contain_input = matcher.can_contain(relative);
        if !may_contain_input && !matcher.matches(relative) {
            return Ok(());
        }
        let kind = child
            .file_type()
            .map_err(|_| refusal("an input glob's file type could not be read"))?;
        if kind.is_dir() {
            if may_contain_input {
                directories.push(path);
            }
            return Ok(());
        }
        if kind.is_symlink() && path.metadata().is_ok_and(|meta| meta.is_dir()) {
            return Err(refusal("an input glob traverses a linked directory"));
        }
        if matcher.matches(relative) {
            found.insert(relative.to_owned());
        }
        Ok(())
    }

    fn check_budget(&mut self) -> Result<(), Unkeyable> {
        self.visits += 1;
        if self.visits > MAX_VISITS || probe::remaining(self.until).is_err() {
            return Err(refusal(
                "the declared input glob inventory exceeded its limit",
            ));
        }
        Ok(())
    }
}

fn verify_relative(path: &Path) -> Result<(), Unkeyable> {
    if forbidden(path)
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(name) if name != ".git"))
    {
        return Err(refusal(
            "a declared input names a private path or is outside the project",
        ));
    }
    Ok(())
}
