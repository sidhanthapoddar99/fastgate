//! Enumerate globs and literal inputs, for the inputs that a command names and for hints.

use super::{
    boundary::{children, verify_repo_prefix},
    excludes::{Exclusions, verify_workspace_file},
    refusal,
};
use crate::Unkeyable;
use crate::globs::{GlobScope, start as glob_start};
use crate::probe;
use fastgate_base::forbidden;
use fastgate_workspace::select::{Compiled, Pattern};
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
    let excluded = private.as_slice();
    Walk::new(root, until, None).paths(with_folders(root, patterns).iter(), excluded, false)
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

/// The paths outside every dependency store that the stores the target's walk meets lead to.
pub(super) fn linked_roots<'a>(
    compiled: &'a Compiled,
    target: &str,
    root: &'a Path,
    until: Instant,
    exclusions: Exclusions<'a>,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let mut walker = Walk::new(root, until, Some(exclusions));
    walker.declared(compiled, target)?;
    let mut roots = BTreeSet::new();
    while let Some(target) = walker.next_source() {
        if roots.insert(target.clone()) {
            walker.workspace(&target)?;
        }
    }
    Ok(roots)
}

// A literal entry and its recursive glob together cover the whole tree, including a link at
// its root. Leave all other glob relationships to the ownership matcher.
pub(super) fn excluded_trees(except: &[Pattern]) -> Vec<&Path> {
    let patterns: BTreeSet<_> = except.iter().map(|pattern| pattern.glob.as_str()).collect();
    patterns
        .iter()
        .filter_map(|pattern| {
            let dir = pattern.strip_suffix("/**")?;
            let path = Path::new(dir);
            (patterns.contains(dir)
                && !dir.contains(['*', '?', '[', ']', '{', '}', '\\'])
                && dir.split('/').all(|component| !component.is_empty())
                && verify_relative(path).is_ok())
            .then_some(path)
        })
        .collect()
}

fn pruned(path: &Path, excluded: &[&Path]) -> bool {
    excluded.iter().any(|directory| path.starts_with(directory))
}

struct Walk<'a> {
    root: &'a Path,
    until: Instant,
    visits: usize,
    /// What a walk for hints passes over. An explicit input counts wherever it lies.
    exclusions: Option<Exclusions<'a>>,
}

struct Scan<'a> {
    matcher: Option<&'a GlobScope>,
    except: &'a [&'a Path],
    /// Whether the walk leaves out what the exclusions name. A read counts even there.
    prunes: bool,
}

impl Scan<'_> {
    fn can_contain(&self, directory: &Path) -> bool {
        self.matcher
            .is_none_or(|matcher| matcher.can_contain(directory))
    }

    fn matches(&self, path: &Path) -> bool {
        self.matcher.is_none_or(|matcher| matcher.matches(path))
    }
}

impl<'a> Walk<'a> {
    fn new(root: &'a Path, until: Instant, exclusions: Option<Exclusions<'a>>) -> Self {
        Self {
            root,
            until,
            visits: 0,
            exclusions,
        }
    }

    /// Walks what `target` reads and what its rules give it, which finds the stores there.
    fn declared(&mut self, compiled: &Compiled, target: &str) -> Result<(), Unkeyable> {
        let Some(led) = compiled.leads().to(target) else {
            return Ok(());
        };
        self.paths(led.named(), &[], false)?;
        for rule in led.rules.iter().map(|rule| &compiled.model().rules[*rule]) {
            let excluded = excluded_trees(&rule.except);
            self.paths(rule.paths.iter(), &excluded, true)?;
        }
        Ok(())
    }

    fn next_source(&mut self) -> Option<PathBuf> {
        self.exclusions.as_mut()?.next_source()
    }

    fn workspace(&mut self, target: &Path) -> Result<(), Unkeyable> {
        self.check_budget()?;
        verify_relative(target)?;
        let scan = Scan {
            matcher: None,
            except: &[],
            prunes: true,
        };
        if self.passes(target, true, &scan)? {
            return Ok(());
        }
        let path = self.root.join(target);
        let kind = path
            .symlink_metadata()
            .map_err(|_| refusal("the linked workspace destination could not be read"))?
            .file_type();
        if kind.is_dir() {
            self.scan(path, &scan, &mut BTreeSet::new())?;
        } else if !kind.is_file() {
            return Err(refusal(
                "the linked workspace destination changed or is unsupported",
            ));
        }
        Ok(())
    }

    fn paths<'pattern>(
        &mut self,
        patterns: impl Iterator<Item = &'pattern Pattern>,
        except: &[&Path],
        prunes: bool,
    ) -> Result<BTreeSet<PathBuf>, Unkeyable> {
        let mut found = BTreeSet::new();
        for input in patterns {
            if crate::globs::pattern(&input.glob) {
                let prefix = glob_start(&input.glob);
                let matcher = GlobScope::new(std::slice::from_ref(input))?;
                let scan = Scan {
                    matcher: Some(&matcher),
                    except,
                    prunes,
                };
                self.scan(self.root.join(prefix), &scan, &mut found)?;
            } else {
                let path = PathBuf::from(&input.glob);
                verify_relative(&path)?;
                if !pruned(&path, except) {
                    found.insert(path);
                }
            }
        }
        Ok(found)
    }

    fn scan(
        &mut self,
        start: PathBuf,
        scan: &Scan<'_>,
        found: &mut BTreeSet<PathBuf>,
    ) -> Result<(), Unkeyable> {
        let relative = start
            .strip_prefix(self.root)
            .map_err(|_| refusal("a declared input is outside the project"))?;
        if pruned(relative, scan.except) {
            return Ok(());
        }
        verify_relative(relative)?;
        if let Some(exclusions) = &mut self.exclusions {
            exclusions.verify_store_prefix(relative)?;
        }
        if self.passes(relative, true, scan)? {
            return Ok(());
        }
        verify_repo_prefix(self.root, relative)?;
        if let Some(exclusions) = &mut self.exclusions {
            exclusions.discover_stores(relative, scan.except)?;
        }
        let mut directories = vec![start];
        while let Some(dir) = directories.pop() {
            self.check_budget()?;
            let relative = dir
                .strip_prefix(self.root)
                .map_err(|_| refusal("a declared input is outside the project"))?;
            if pruned(relative, scan.except) {
                continue;
            }
            verify_relative(relative)?;
            if self.passes(relative, true, scan)? {
                continue;
            }
            let Some(children) = children(self.root, &dir)? else {
                continue;
            };
            for child in children {
                self.check_budget()?;
                let child = child
                    .map_err(|_| refusal("an input glob's directory entry could not be read"))?;
                self.visit(child, scan, &mut directories, found)?;
            }
        }
        Ok(())
    }

    fn visit(
        &mut self,
        child: fs::DirEntry,
        scan: &Scan<'_>,
        directories: &mut Vec<PathBuf>,
        found: &mut BTreeSet<PathBuf>,
    ) -> Result<(), Unkeyable> {
        let path = child.path();
        let relative = path
            .strip_prefix(self.root)
            .expect("a checked directory child");
        if child.file_name() == ".git" || pruned(relative, scan.except) {
            return Ok(());
        }
        if forbidden(relative) {
            let ignored = |out: &Exclusions<'_>| out.ignores(relative);
            if scan.matcher.is_none() && !self.exclusions.as_ref().is_some_and(ignored) {
                return Err(refusal(
                    "a linked workspace contains an unkeyed private entry",
                ));
            }
            return Ok(());
        }
        if relative.to_str().is_none() {
            return Err(refusal("an input glob encountered a non-UTF-8 path"));
        }
        let may_contain_input = scan.can_contain(relative);
        if !may_contain_input && !scan.matches(relative) {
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
        if self.passes(relative, false, scan)? {
            return Ok(());
        }
        if kind.is_symlink() {
            if path.metadata().is_ok_and(|meta| meta.is_dir()) {
                return Err(refusal("an input glob traverses a linked directory"));
            }
            if scan.matcher.is_none() {
                verify_workspace_file(self.root, relative)?;
            }
        }
        if scan.matches(relative) {
            found.insert(relative.to_owned());
        }
        Ok(())
    }

    fn passes(
        &mut self,
        relative: &Path,
        directory: bool,
        scan: &Scan<'_>,
    ) -> Result<bool, Unkeyable> {
        match &mut self.exclusions {
            Some(exclusions) if scan.prunes => exclusions.skip(relative, directory),
            _ => Ok(false),
        }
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
